//! Graceful quit on SIGTERM / SIGINT / SIGHUP so pending edits flush before exit.

use gpui_kit::App;

#[cfg(unix)]
pub fn on_termination_signal(cx: &mut App, quit: impl FnOnce(&mut App) + 'static) {
    use async_signal::{Signal, Signals};
    use futures::StreamExt as _;

    let mut signals = match Signals::new([Signal::Term, Signal::Int, Signal::Hup]) {
        Ok(signals) => signals,
        Err(error) => {
            log_line!("rushes: cannot listen for termination signals: {error}");
            return;
        }
    };
    let (received, first) = futures::channel::oneshot::channel();
    cx.background_executor()
        .spawn(async move {
            let Some(Ok(signal)) = signals.next().await else { return };
            _ = received.send(());
            log_line!("rushes: {signal:?} received, saving and quitting");
            if let Some(Ok(signal)) = signals.next().await {
                log_line!("rushes: {signal:?} received again, quitting now");
                std::process::exit(128 + signal as i32);
            }
        })
        .detach();
    cx.spawn(async move |cx| {
        if first.await.is_ok() {
            cx.update(quit);
        }
    })
    .detach();
}

#[cfg(not(unix))]
pub fn on_termination_signal(_: &mut App, _: impl FnOnce(&mut App) + 'static) {}
