use strata_server::*;

fn posting(account: u32, asset: u16, delta: i64) -> Posting {
    Posting {
        account: AccountId(account),
        asset: AssetId(asset),
        delta,
    }
}

#[test]
fn ledger_commits_balanced_multiasset_entries_once() {
    let mut ledger = Ledger::default();
    let journal = vec![
        posting(1, 7, -5),
        posting(2, 7, 3),
        posting(2, 7, 2),
        posting(1, 8, -8),
        posting(2, 8, 8),
    ];
    for _ in 0..2 {
        assert_eq!(
            ledger.post("request", "fund".into(), journal.clone(), |a| a
                == AccountId(2)),
            Ok(1)
        );
    }
    assert_eq!(ledger.balance(AccountId(2), AssetId(7)), 5);
    assert_eq!(ledger.balance(AccountId(2), AssetId(8)), 8);
    assert_eq!(ledger.journal().len(), 1);
    assert_eq!(ledger.receipt("request").unwrap().postings, journal);
    assert_eq!(
        ledger.post("request", "different".into(), journal, |_| false),
        Err(LedgerError::Conflict)
    );
}

#[test]
fn invalid_or_overflowing_postings_are_atomic() {
    let mut ledger = Ledger::default();
    ledger
        .post(
            "fund",
            "fund".into(),
            vec![posting(1, 7, -i64::MAX), posting(2, 7, i64::MAX)],
            |_| false,
        )
        .unwrap();
    let before = ledger.balances().clone();
    let inputs = [
        (
            vec![
                posting(1, 7, -1),
                posting(2, 7, 1),
                posting(1, 8, -5),
                posting(2, 8, 5),
            ],
            LedgerError::Overflow,
        ),
        (
            vec![posting(2, 8, -1), posting(1, 8, 1)],
            LedgerError::Insufficient(AccountId(2), AssetId(8), 0, 1),
        ),
        (
            vec![posting(1, 7, -1), posting(2, 8, 1)],
            LedgerError::Unbalanced(AssetId(7), -1),
        ),
    ];
    for (postings, expected) in inputs {
        assert_eq!(
            ledger.post("failed", "failed".into(), postings, |a| a == AccountId(2)),
            Err(expected)
        );
        assert_eq!(ledger.balances(), &before);
        assert_eq!(ledger.journal().len(), 1);
        assert!(ledger.receipt("failed").is_none());
    }
}

#[test]
fn server_rejects_reserved_port_and_drains_ordered_input() {
    let mut config = ServerConfig {
        bind: ([127, 0, 0, 1], 8742).into(),
        max_clients: 1,
        drain: ShardDrainState::Ok,
    };
    assert_eq!(config.validate(), Err(ConfigError::ReservedPort));
    config.bind.set_port(0);
    let mut authority = InputOrder::<8>::new(config, 2).unwrap();
    assert_eq!(authority.admit(5), Ok(()));
    assert_eq!(authority.admit(6), Err(InputError::Capacity));
    let input = InputEnvelope {
        session: 5,
        sequence: 1,
        tick: 10,
        version: 2,
        payload: b"data",
    };
    assert_eq!(
        authority.accept(
            InputEnvelope {
                sequence: 2,
                ..input
            },
            10..=12
        ),
        Err(InputError::Sequence)
    );
    assert_eq!(
        authority.accept(
            InputEnvelope {
                payload: b"123456789",
                ..input
            },
            10..=12
        ),
        Err(InputError::Payload)
    );
    assert_eq!(
        authority.accept(
            InputEnvelope {
                version: 1,
                ..input
            },
            10..=12
        ),
        Err(InputError::Version)
    );
    assert_eq!(
        authority.accept(InputEnvelope { tick: 9, ..input }, 10..=12),
        Err(InputError::Tick)
    );
    assert_eq!(authority.accept(input, 10..=12), Ok(()));
    assert_eq!(authority.accept(input, 10..=12), Err(InputError::Sequence));
    let maintenance = ShardDrainState::MaintenanceSoon {
        drain_seconds_remaining: 2,
    };
    authority.set_drain(maintenance.advance(1));
    assert_eq!(authority.admit(6), Err(InputError::Drain));
    assert_eq!(
        authority.accept(
            InputEnvelope {
                sequence: 2,
                ..input
            },
            10..=12
        ),
        Ok(())
    );
    authority.set_drain(maintenance.advance(2));
    assert_eq!(
        authority.accept(
            InputEnvelope {
                sequence: 3,
                ..input
            },
            10..=12
        ),
        Err(InputError::Drain)
    );
}

#[test]
fn migrations_validate_before_writes_and_resume_in_order() {
    let first = MigrationSpec {
        version: 1,
        name: "base",
        sql: "select 1",
    };
    let second = MigrationSpec {
        version: 2,
        name: "index",
        sql: "select 2",
    };
    let mut versions = vec![];
    assert_eq!(
        apply_migrations(&[second, first], 0, |m| {
            versions.push(m.version);
            Ok::<_, ()>(())
        }),
        Err(MigrationError::InvalidCatalog(1))
    );
    assert!(versions.is_empty());
    assert_eq!(
        apply_migrations(&[first, second], 1, |m| {
            versions.push(m.version);
            Ok::<_, ()>(())
        }),
        Ok(2)
    );
    assert_eq!(versions, [2]);
    assert_eq!(
        apply_migrations(&[first, second], 1, |_| Err("write failed")),
        Err(MigrationError::Apply {
            version: 2,
            error: "write failed"
        })
    );
}

#[test]
fn server_random_stream_retains_legacy_high_word_order() {
    let mut generator = ServerPcg32::seed_from_u64(42, 54);
    assert_eq!(generator.next_u64(), 0xa15c_02b7_7b47_f409);
    assert_eq!(generator.next_u32(), 0xba1d_3330);
}
