use crate::app::runtime::Runtime;
use crate::tui::data::DataEvent;
use crossterm::event::{
    Event, EventStream, KeyEvent, KeyEventKind, MouseButton, MouseEvent, MouseEventKind,
};
use futures_util::StreamExt;
use kiteconnect::ticker::{TickerEvent, TickerEvents};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::task::JoinHandle;

#[derive(Debug)]
pub enum AppEvent {
    Key(KeyEvent),
    Paste(String),
    Shutdown,
    Mouse(MouseEvent),
    Resize,
    Ws(TickerEvent),
    Data(DataEvent),
    Timer,
    Session(SessionChange),
}

pub(super) const FRAME_INTERVAL: Duration = Duration::from_millis(16);

/// Wait indefinitely when idle. Only mouse motion and quote packets can
/// delay a redraw. Apply every packet in order (trails and candles need
/// intermediate prices), and flush the final hover before any other event.
pub(super) async fn receive_frame(
    events: &mut mpsc::Receiver<AppEvent>,
    deadline: tokio::time::Instant,
    mut apply: impl FnMut(AppEvent),
) -> bool {
    let Some(mut event) = events.recv().await else {
        return false;
    };
    let mut motion = None;
    loop {
        // Drain the current queue together, including queued confirmations.
        // A producer refilling the channel cannot extend this batch forever.
        let mut immediate = false;
        let queued = events.len();
        let pending = std::iter::from_fn(|| events.try_recv().ok()).take(queued);
        for event in std::iter::once(event).chain(pending) {
            match event {
                AppEvent::Mouse(mouse) if mouse.kind == MouseEventKind::Moved => {
                    motion = Some(mouse);
                }
                other => {
                    if let Some(mouse) = motion.take() {
                        apply(AppEvent::Mouse(mouse));
                    }
                    immediate |= !matches!(other, AppEvent::Ws(TickerEvent::Ticks(_)));
                    apply(other);
                }
            }
        }
        if immediate || tokio::time::Instant::now() >= deadline {
            break;
        }
        tokio::select! {
            biased;
            () = tokio::time::sleep_until(deadline) => break,
            next = events.recv() => match next {
                Some(next) => event = next,
                None => break,
            },
        }
    }
    if let Some(mouse) = motion {
        apply(AppEvent::Mouse(mouse));
    }
    true
}

/// How the saved session changed under a running TUI.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SessionChange {
    /// `kite auth logout` cleared it.
    SignedOut,
    /// A new login replaced it.
    Replaced,
}

/// Reports the first change to the saved access token the TUI started with,
/// checking every `every`.
pub fn spawn_session_watch(
    rt: Runtime,
    token: String,
    every: Duration,
    tx: mpsc::Sender<AppEvent>,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(every);
        loop {
            interval.tick().await;
            let change = match rt.saved_access_token() {
                Ok(Some(saved)) if saved == token => continue,
                Ok(Some(_)) => SessionChange::Replaced,
                Ok(None) => SessionChange::SignedOut,
                Err(_) => continue,
            };
            let _ = tx.send(AppEvent::Session(change)).await;
            return;
        }
    })
}

pub fn spawn_terminal_events(tx: mpsc::Sender<AppEvent>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut stream = EventStream::new();
        while let Some(Ok(event)) = stream.next().await {
            let app_event = match event {
                Event::Key(key) if key.kind != KeyEventKind::Release => AppEvent::Key(key),
                Event::Mouse(mouse)
                    if matches!(
                        mouse.kind,
                        MouseEventKind::Down(MouseButton::Left)
                            | MouseEventKind::Up(MouseButton::Left)
                            | MouseEventKind::ScrollUp
                            | MouseEventKind::ScrollDown
                            | MouseEventKind::Moved
                            | MouseEventKind::Drag(MouseButton::Left)
                    ) =>
                {
                    AppEvent::Mouse(mouse)
                }
                Event::Resize(_, _) => AppEvent::Resize,
                Event::Paste(text) => AppEvent::Paste(text),
                _ => continue,
            };
            if tx.send(app_event).await.is_err() {
                return;
            }
        }
    })
}

pub fn normalize_key(mut key: KeyEvent) -> KeyEvent {
    if key.code == crossterm::event::KeyCode::Char('h')
        && key.modifiers == crossterm::event::KeyModifiers::CONTROL
    {
        key.code = crossterm::event::KeyCode::Backspace;
        key.modifiers = crossterm::event::KeyModifiers::NONE;
    }
    key
}

pub fn is_text_key(key: KeyEvent) -> bool {
    use crossterm::event::{KeyCode, KeyModifiers};
    matches!(key.code, KeyCode::Char(character) if !character.is_control())
        && (!key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
            || key
                .modifiers
                .contains(KeyModifiers::CONTROL | KeyModifiers::ALT))
}

pub fn spawn_shutdown_events(tx: mpsc::Sender<AppEvent>) -> std::io::Result<JoinHandle<()>> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut terminate = signal(SignalKind::terminate())?;
        let mut hangup = signal(SignalKind::hangup())?;
        let mut interrupt = signal(SignalKind::interrupt())?;
        Ok(tokio::spawn(async move {
            tokio::select! { _ = terminate.recv() => {}, _ = hangup.recv() => {}, _ = interrupt.recv() => {} }
            let _ = tx.send(AppEvent::Shutdown).await;
        }))
    }
    #[cfg(windows)]
    {
        let mut close = tokio::signal::windows::ctrl_close()?;
        let mut logoff = tokio::signal::windows::ctrl_logoff()?;
        let mut shutdown = tokio::signal::windows::ctrl_shutdown()?;
        let mut interrupt = tokio::signal::windows::ctrl_c()?;
        Ok(tokio::spawn(async move {
            tokio::select! { _ = close.recv() => {}, _ = logoff.recv() => {}, _ = shutdown.recv() => {}, _ = interrupt.recv() => {} }
            let _ = tx.send(AppEvent::Shutdown).await;
        }))
    }
}

pub fn spawn_timer(tx: mpsc::Sender<AppEvent>) -> JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(250));
        loop {
            interval.tick().await;
            if tx.send(AppEvent::Timer).await.is_err() {
                return;
            }
        }
    })
}

pub fn forward_ws_events(mut rx: TickerEvents, tx: mpsc::Sender<AppEvent>) -> JoinHandle<()> {
    tokio::spawn(async move {
        while let Some(event) = rx.recv().await {
            if tx.send(AppEvent::Ws(event)).await.is_err() {
                return;
            }
        }
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WsState {
    Connecting,
    Connected,
    Reconnecting,
    Closed,
}

#[cfg(test)]
mod tests {
    use super::{AppEvent, SessionChange, spawn_session_watch};
    use crate::app::runtime::Runtime;
    use crate::cli::Cli;
    use clap::Parser;
    use std::time::Duration;

    fn moved(column: u16) -> AppEvent {
        AppEvent::Mouse(crossterm::event::MouseEvent {
            kind: crossterm::event::MouseEventKind::Moved,
            column,
            row: 2,
            modifiers: crossterm::event::KeyModifiers::NONE,
        })
    }

    #[tokio::test(start_paused = true)]
    async fn motion_flushes_before_discrete_input_without_waiting() {
        let (tx, mut rx) = tokio::sync::mpsc::channel(8);
        for event in [
            moved(1),
            moved(2),
            AppEvent::Resize,
            moved(3),
            AppEvent::Shutdown,
        ] {
            tx.try_send(event).unwrap();
        }
        let start = tokio::time::Instant::now();
        let mut seen = Vec::new();
        super::receive_frame(&mut rx, start + super::FRAME_INTERVAL, |e| seen.push(e)).await;
        assert_eq!(start, tokio::time::Instant::now());
        assert!(matches!(seen.as_slice(),
            [AppEvent::Mouse(a), AppEvent::Resize, AppEvent::Mouse(b), AppEvent::Shutdown]
                if (a.column, b.column) == (2, 3)));
    }

    #[tokio::test(start_paused = true)]
    async fn sustained_streams_are_paced_and_flush_the_last_event() {
        use kiteconnect::ticker::TickerEvent;
        use tokio::time::Instant;
        for (motion, interval) in [
            (true, Duration::ZERO),
            (true, super::FRAME_INTERVAL),
            (false, Duration::ZERO),
            (false, super::FRAME_INTERVAL),
        ] {
            let (tx, mut rx) = tokio::sync::mpsc::channel(1024);
            let producer = tokio::spawn(async move {
                for i in 1..=2000 {
                    tokio::time::sleep(Duration::from_millis(1)).await;
                    let event = if motion {
                        moved(i)
                    } else {
                        AppEvent::Ws(TickerEvent::Ticks(vec![]))
                    };
                    tx.send(event).await.unwrap();
                }
                // Leave the channel open through the trailing frame.
                tokio::time::sleep(Duration::from_millis(50)).await;
            });
            let mut draws = 1;
            let mut ticks = 0;
            let mut last = 0;
            while super::receive_frame(&mut rx, Instant::now() + interval, |event| match event {
                AppEvent::Mouse(mouse) => last = mouse.column,
                AppEvent::Ws(TickerEvent::Ticks(_)) => ticks += 1,
                _ => unreachable!(),
            })
            .await
            {
                draws += 1;
            }
            producer.await.unwrap();
            println!("motion={motion} interval={interval:?} events=2000 draws={draws}");
            if interval.is_zero() {
                assert_eq!(draws, 2001);
            } else {
                assert!((126..=127).contains(&draws));
            }
            if motion {
                assert_eq!(last, 2000);
            } else {
                assert_eq!(ticks, 2000);
            }
        }
    }

    #[tokio::test]
    async fn the_session_watch_reports_a_cleared_or_replaced_token() {
        for (saved_after, expected) in [
            (None, SessionChange::SignedOut),
            (Some("new-token"), SessionChange::Replaced),
        ] {
            let dir = std::env::temp_dir().join(format!(
                "kite-session-watch-{}-{expected:?}",
                std::process::id()
            ));
            std::fs::create_dir_all(&dir).unwrap();
            let path = dir.join("config.json");
            let write = |token: Option<&str>| {
                std::fs::write(
                    &path,
                    serde_json::json!({ "access_token": token }).to_string(),
                )
                .unwrap();
            };
            write(Some("old-token"));
            let rt = Runtime::from_cli(
                &Cli::try_parse_from(["kite", "--config", path.to_str().unwrap()]).unwrap(),
            );
            let (tx, mut rx) = tokio::sync::mpsc::channel(1);
            let watch = spawn_session_watch(rt, "old-token".into(), Duration::from_millis(10), tx);

            tokio::time::sleep(Duration::from_millis(50)).await;
            assert!(
                rx.try_recv().is_err(),
                "an unchanged session is not reported"
            );
            write(saved_after);
            let event = rx.recv().await.expect("the change is reported");
            assert!(
                matches!(event, AppEvent::Session(change) if change == expected),
                "{event:?}"
            );
            watch.await.unwrap();
            std::fs::remove_dir_all(&dir).ok();
        }
    }
}
