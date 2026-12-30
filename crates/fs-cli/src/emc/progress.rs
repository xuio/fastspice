//! Lines on stderr while the runs of a plan take long (`emc`, `ddr`).

/// Does `work`, which calls its argument after every run, in order. Every [`EVERY`] seconds a line
/// says how far it is, when `on`. `all`: the runs there are so far; `name(i)`: number and words of
/// the run after `i` of them have ended. `command`: whose lines they are.
#[cfg(not(target_family = "wasm"))]
pub fn shown<T>(
    command: &str,
    on: bool,
    all: usize,
    name: &(dyn Fn(usize) -> Option<(usize, String)> + Sync),
    work: impl FnOnce(&dyn Fn()) -> T,
) -> T {
    use std::sync::mpsc::{RecvTimeoutError, channel};
    if !on {
        return work(&|| ());
    }
    let (tx, rx) = channel::<()>();
    let begin = std::time::Instant::now();
    std::thread::scope(|s| {
        s.spawn(move || {
            let (mut ended, mut lines) = (0, 0);
            loop {
                let next = begin + EVERY * (lines + 1);
                match rx.recv_timeout(next.saturating_duration_since(std::time::Instant::now())) {
                    Ok(()) => ended += 1,
                    Err(RecvTimeoutError::Disconnected) => return,
                    Err(RecvTimeoutError::Timeout) => {
                        lines += 1;
                        if let Some((n, what)) = name(ended) {
                            let t = EVERY.as_secs() * u64::from(lines);
                            eprintln!("fastspice {command}: {t} s, at run {n} of {all}: {what}");
                        }
                    }
                }
            }
        });
        // the sender goes with the work, which ends the thread at once
        let tx = tx;
        work(&|| {
            // the thread lives as long as the sender
            let _ = tx.send(());
        })
    })
}

#[cfg(not(target_family = "wasm"))]
const EVERY: std::time::Duration = std::time::Duration::from_secs(10);

/// The browser build has no stderr to write to.
#[cfg(target_family = "wasm")]
pub fn shown<T>(
    _: &str,
    _: bool,
    _: usize,
    _: &(dyn Fn(usize) -> Option<(usize, String)> + Sync),
    work: impl FnOnce(&dyn Fn()) -> T,
) -> T {
    work(&|| ())
}
