use crate::{frame::EthFrame, instructions::EthInstructions, EthPrecompiles};
use context::{BlockEnv, Cfg, CfgEnv, Context, Evm, FrameStack, Journal, TxEnv};
use context_interface::{Block, Database, JournalTr, Transaction};
use database_interface::EmptyDB;
use interpreter::interpreter::EthInterpreter;
use primitives::hardfork::SpecId;

/// Type alias for a mainnet EVM instance with standard Ethereum components.
pub type MainnetEvm<CTX, INSP = ()> =
    Evm<CTX, INSP, EthInstructions<EthInterpreter, CTX>, EthPrecompiles, EthFrame<EthInterpreter>>;

/// Type alias for a mainnet context with standard Ethereum environment types.
pub type MainnetContext<DB> = Context<BlockEnv, TxEnv, CfgEnv, DB, Journal<DB>, ()>;

/// Trait for building mainnet EVM instances from contexts.
pub trait MainBuilder: Sized {
    /// The context type that will be used in the EVM.
    type Context;

    /// Builds a mainnet EVM instance without an inspector.
    fn build_mainnet(self) -> MainnetEvm<Self::Context>;

    /// Builds a mainnet EVM instance with the provided inspector.
    fn build_mainnet_with_inspector<INSP>(self, inspector: INSP)
        -> MainnetEvm<Self::Context, INSP>;
}

impl<BLOCK, TX, CFG, DB, JOURNAL, CHAIN> MainBuilder for Context<BLOCK, TX, CFG, DB, JOURNAL, CHAIN>
where
    BLOCK: Block,
    TX: Transaction,
    CFG: Cfg,
    DB: Database,
    JOURNAL: JournalTr<Database = DB>,
{
    type Context = Self;

    fn build_mainnet(self) -> MainnetEvm<Self::Context> {
        let spec = self.cfg.spec().into();
        Evm {
            ctx: self,
            inspector: (),
            instruction: EthInstructions::new_mainnet_with_spec(spec),
            precompiles: EthPrecompiles::new(spec),
            frame_stack: FrameStack::new_prealloc(8),
            #[cfg(feature = "asyncdb")]
            async_stack: database_interface::async_db::FiberStack::default(),
        }
    }

    fn build_mainnet_with_inspector<INSP>(
        self,
        inspector: INSP,
    ) -> MainnetEvm<Self::Context, INSP> {
        let spec = self.cfg.spec().into();
        Evm {
            ctx: self,
            inspector,
            instruction: EthInstructions::new_mainnet_with_spec(spec),
            precompiles: EthPrecompiles::new(spec),
            frame_stack: FrameStack::new_prealloc(8),
            #[cfg(feature = "asyncdb")]
            async_stack: database_interface::async_db::FiberStack::default(),
        }
    }
}

/// Trait used to initialize Context with default mainnet types.
pub trait MainContext {
    /// Creates a new mainnet context with default configuration.
    fn mainnet() -> Self;
}

impl MainContext for Context<BlockEnv, TxEnv, CfgEnv, EmptyDB, Journal<EmptyDB>, ()> {
    fn mainnet() -> Self {
        Context::new(EmptyDB::new(), SpecId::default())
    }
}

#[cfg(test)]
mod test {
    use crate::{ExecuteEvm, MainBuilder, MainContext};
    use alloy_signer::{Either, SignerSync};
    use alloy_signer_local::PrivateKeySigner;
    use bytecode::{
        opcode::{PUSH1, SSTORE},
        Bytecode,
    };
    use context::{Context, TxEnv};
    use context_interface::transaction::Authorization;
    use database::{BenchmarkDB, EEADDRESS, FFADDRESS};
    use primitives::{hardfork::SpecId, StorageKey, StorageValue, TxKind, U256};

    #[test]
    fn eip8024_can_be_enabled_independently_of_amsterdam() {
        use bytecode::opcode::{DUPN, EXCHANGE, SWAPN};
        use context::{
            result::{ExecutionResult, HaltReason},
            CfgEnv,
        };
        use primitives::Bytes;
        use std::vec;

        for opcode in [DUPN, SWAPN, EXCHANGE] {
            let (mut code, expected) = if opcode == EXCHANGE {
                // Exchange the bottom two values and pop the unchanged top value.
                (
                    vec![0x60, 0, 0x60, 1, 0x60, 2, EXCHANGE, 0x8e, 0x50],
                    U256::ZERO,
                )
            } else {
                let mut code = vec![0x60, 1];
                code.extend([0x5f; 16]);
                if opcode == SWAPN {
                    code.extend([0x60, 2]);
                }
                code.extend([opcode, 0x80]);
                (code, U256::from(1))
            };
            code.extend([0x5f, 0x52, 0x60, 0x20, 0x5f, 0xf3]);

            for (spec, override_flag, enabled) in [
                (SpecId::OSAKA, None, false),
                (SpecId::OSAKA, Some(true), true),
                (SpecId::AMSTERDAM, None, true),
                (SpecId::AMSTERDAM, Some(false), false),
            ] {
                let mut cfg = CfgEnv::new_with_spec(spec);
                if let Some(enable) = override_flag {
                    cfg = cfg.with_enable_amsterdam_eip8024(enable);
                }
                let mut evm = Context::mainnet()
                    .with_cfg(cfg)
                    .with_db(BenchmarkDB::new_bytecode(Bytecode::new_legacy(
                        Bytes::copy_from_slice(&code),
                    )))
                    .build_mainnet();
                let result = evm
                    .transact(
                        TxEnv::builder()
                            .caller(EEADDRESS)
                            .kind(TxKind::Call(FFADDRESS))
                            .gas_limit(100_000)
                            .build()
                            .unwrap(),
                    )
                    .unwrap()
                    .result;
                if enabled {
                    assert!(result.is_success(), "{spec:?}, {opcode:x}: {result:?}");
                    assert_eq!(U256::from_be_slice(result.output().unwrap()), expected);
                } else {
                    assert!(
                        matches!(
                            result,
                            ExecutionResult::Halt {
                                reason: HaltReason::NotActivated,
                                ..
                            }
                        ),
                        "{spec:?}, {opcode:x}: {result:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn sanity_eip7702_tx() {
        let signer = PrivateKeySigner::random();
        let auth = Authorization {
            chain_id: U256::ZERO,
            nonce: 0,
            address: FFADDRESS,
        };
        let signature = signer.sign_hash_sync(&auth.signature_hash()).unwrap();
        let auth = auth.into_signed(signature);

        let bytecode = Bytecode::new_legacy([PUSH1, 0x01, PUSH1, 0x01, SSTORE].into());

        let ctx = Context::mainnet()
            .modify_cfg_chained(|cfg| cfg.set_spec_and_mainnet_gas_params(SpecId::PRAGUE))
            .with_db(BenchmarkDB::new_bytecode(bytecode));

        let mut evm = ctx.build_mainnet();

        let state = evm
            .transact(
                TxEnv::builder()
                    .gas_limit(100_000)
                    .authorization_list(vec![Either::Left(auth)])
                    .caller(EEADDRESS)
                    .kind(TxKind::Call(signer.address()))
                    .build()
                    .unwrap(),
            )
            .unwrap()
            .state;

        let auth_acc = state.get(&signer.address()).unwrap();
        assert_eq!(auth_acc.info.code, Some(Bytecode::new_eip7702(FFADDRESS)));
        assert_eq!(auth_acc.info.nonce, 1);
        assert_eq!(
            auth_acc
                .storage
                .get(&StorageKey::from(1))
                .unwrap()
                .present_value,
            StorageValue::from(1)
        );
    }

    #[test]
    fn static_gas_follows_spec_changed_after_build() {
        use bytecode::opcode::{EXTCODESIZE, POP, SLOAD, STOP};
        use context::CfgEnv;

        // EXTCODESIZE and SLOAD have different static gas in each pair of specs.
        let code = Bytecode::new_legacy(
            [PUSH1, 0x42, EXTCODESIZE, POP, PUSH1, 0x43, SLOAD, POP, STOP].into(),
        );
        let gas_used = |built: SpecId, run: SpecId| {
            let mut evm = Context::mainnet()
                .with_cfg(CfgEnv::new_with_spec(built))
                .with_db(BenchmarkDB::new_bytecode(code.clone()))
                .build_mainnet();
            evm.ctx.modify_cfg(|cfg| *cfg = CfgEnv::new_with_spec(run));
            let result = evm
                .transact(
                    TxEnv::builder()
                        .caller(EEADDRESS)
                        .kind(TxKind::Call(FFADDRESS))
                        .gas_limit(100_000)
                        .build()
                        .unwrap(),
                )
                .unwrap()
                .result;
            assert!(result.is_success(), "{built:?} -> {run:?}: {result:?}");
            result.tx_gas_used()
        };

        for (built, run) in [
            (SpecId::OSAKA, SpecId::AMSTERDAM),
            (SpecId::AMSTERDAM, SpecId::OSAKA),
            (SpecId::HOMESTEAD, SpecId::BERLIN),
            (SpecId::BERLIN, SpecId::HOMESTEAD),
        ] {
            assert_eq!(
                gas_used(built, run),
                gas_used(run, run),
                "built at {built:?}, run at {run:?}"
            );
        }
    }
}
