use one30r_core::{Session, SessionConfig, Snapshot, TICK_MS};

#[test]
fn a_new_session_starts_at_zero() {
    let session = Session::start(SessionConfig { seed: 130 });

    assert_eq!(
        session.snapshot(),
        Snapshot {
            tick: 0,
            elapsed_ms: 0,
        }
    );
    assert_eq!(session.config().seed, 130);
}

#[test]
fn the_session_clock_advances_at_a_fixed_500_hz() {
    let mut session = Session::start(SessionConfig { seed: 130 });

    for _ in 0..500 {
        session.advance();
    }

    assert_eq!(TICK_MS, 2);
    let snapshot = session.snapshot();
    assert_eq!(snapshot.tick, 500);
    assert_eq!(snapshot.elapsed_ms, 1_000);
}
