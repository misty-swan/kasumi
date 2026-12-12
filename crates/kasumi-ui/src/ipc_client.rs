use std::time::{Duration, Instant};

use iced::futures::SinkExt;
use iced::Subscription;
use kasumi_core::ipc::{read_frame, write_frame, DaemonToUi, UiToDaemon};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt};
use tokio::sync::mpsc;

/// Events emitted by the background IPC client subscription.
#[derive(Clone, Debug)]
pub enum IpcEvent {
    /// Connected to the daemon; includes a channel to send commands to it.
    Connected(mpsc::UnboundedSender<UiToDaemon>),
    /// A message received from the daemon.
    Message(DaemonToUi),
    /// Disconnected from the daemon (client will automatically retry).
    Disconnected,
}

const INITIAL_RETRY_DELAY: Duration = Duration::from_millis(100);
const MAX_RETRY_DELAY: Duration = Duration::from_secs(2);
/// Minimum duration a session must stay alive before resetting reconnection backoff.
const STABLE_SESSION_THRESHOLD: Duration = Duration::from_secs(5);
/// Timeout for graceful stream shutdown during session cleanup.
const SHUTDOWN_TIMEOUT: Duration = Duration::from_millis(100);

/// Exponential backoff state for IPC reconnection attempts.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct ReconnectBackoff {
    current: Duration,
    initial: Duration,
    max: Duration,
    consecutive_failures: u32,
}

impl ReconnectBackoff {
    const fn new(initial: Duration, max: Duration) -> Self {
        Self {
            current: initial,
            initial,
            max,
            consecutive_failures: 0,
        }
    }

    /// Returns the delay to wait before the next attempt and advances the backoff.
    fn next_delay(&mut self) -> Duration {
        let delay = self.current;
        self.consecutive_failures = self.consecutive_failures.saturating_add(1);
        self.current = self.current.saturating_mul(2).min(self.max);
        delay
    }

    /// Resets the backoff delay and failure counter after a stable connection.
    fn reset(&mut self) {
        self.current = self.initial;
        self.consecutive_failures = 0;
    }

    fn consecutive_failures(&self) -> u32 {
        self.consecutive_failures
    }
}

/// Reason a single connected IPC session terminated.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SessionEnd {
    /// The UI receiver dropped its subscription channel; stop reconnecting.
    UiClosed,
    /// The daemon closed the connection cleanly (EOF).
    PeerClosed,
    /// A read or write error occurred, or the outbound command channel closed.
    TransportError,
}

/// Creates an Iced [`Subscription`] that maintains a persistent IPC connection
/// to the Kasumi daemon, reconnecting with exponential backoff on failure.
pub fn subscription(endpoint: String) -> Subscription<IpcEvent> {
    Subscription::run_with_id(
        ("kasumi-ipc-client", endpoint.clone()),
        iced::stream::channel(64, move |mut output| async move {
            let mut backoff = ReconnectBackoff::new(INITIAL_RETRY_DELAY, MAX_RETRY_DELAY);

            loop {
                match connect(&endpoint).await {
                    Ok(stream) => {
                        let prior_failures = backoff.consecutive_failures();
                        if prior_failures > 0 {
                            tracing::info!(
                                endpoint = %endpoint,
                                prior_failures,
                                "reconnected to kasumi-daemon"
                            );
                        } else {
                            tracing::info!(endpoint = %endpoint, "connected to kasumi-daemon");
                        }

                        let connected_at = Instant::now();
                        let end = run_session(stream, &endpoint, &mut output).await;
                        let session_duration = connected_at.elapsed();

                        if end == SessionEnd::UiClosed {
                            tracing::debug!(
                                endpoint = %endpoint,
                                "UI subscription closed; stopping IPC client"
                            );
                            break;
                        }

                        if output.send(IpcEvent::Disconnected).await.is_err() {
                            tracing::debug!(
                                endpoint = %endpoint,
                                "UI subscription closed while reporting disconnect; stopping IPC client"
                            );
                            break;
                        }

                        // Only reset backoff if the session remained healthy long enough;
                        // otherwise keep backing off to avoid tight reconnect loops.
                        if session_duration >= STABLE_SESSION_THRESHOLD {
                            backoff.reset();
                        }

                        let delay = backoff.next_delay();
                        tracing::debug!(
                            endpoint = %endpoint,
                            reason = ?end,
                            session_duration_ms = session_duration.as_millis() as u64,
                            retry_in_ms = delay.as_millis() as u64,
                            "IPC session ended; scheduling reconnect"
                        );
                        tokio::time::sleep(delay).await;
                    }
                    Err(err) => {
                        let delay = backoff.next_delay();
                        let attempt = backoff.consecutive_failures();
                        if attempt == 1 {
                            tracing::warn!(
                                endpoint = %endpoint,
                                error = %err,
                                retry_in_ms = delay.as_millis() as u64,
                                "failed to connect to kasumi-daemon; will retry with backoff"
                            );
                        } else {
                            tracing::debug!(
                                endpoint = %endpoint,
                                attempt,
                                error = %err,
                                retry_in_ms = delay.as_millis() as u64,
                                "still unable to connect to kasumi-daemon"
                            );
                        }
                        tokio::time::sleep(delay).await;
                    }
                }
            }
        }),
    )
}

/// Runs the bidirectional frame loop for a single connected IPC stream.
/// Always performs best-effort cleanup of the outbound queue and stream writer before returning.
async fn run_session<S>(
    stream: S,
    endpoint: &str,
    output: &mut iced::futures::channel::mpsc::Sender<IpcEvent>,
) -> SessionEnd
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut reader, mut writer) = tokio::io::split(stream);
    let (tx, mut rx) = mpsc::unbounded_channel::<UiToDaemon>();

    if let Err(err) = write_frame(&mut writer, &UiToDaemon::RegisterUi).await {
        tracing::warn!(
            endpoint = %endpoint,
            error = %err,
            "failed to send RegisterUi handshake; closing IPC stream"
        );
        cleanup_session(&mut rx, &mut writer, endpoint).await;
        return SessionEnd::TransportError;
    }

    if output.send(IpcEvent::Connected(tx)).await.is_err() {
        tracing::debug!(
            endpoint = %endpoint,
            "failed to deliver Connected event; closing IPC stream"
        );
        cleanup_session(&mut rx, &mut writer, endpoint).await;
        return SessionEnd::UiClosed;
    }

    let end = loop {
        tokio::select! {
            incoming = read_frame::<_, DaemonToUi>(&mut reader) => {
                match incoming {
                    Ok(Some(msg)) => {
                        if output.send(IpcEvent::Message(msg)).await.is_err() {
                            break SessionEnd::UiClosed;
                        }
                    }
                    Ok(None) => {
                        tracing::info!(endpoint = %endpoint, "kasumi-daemon closed IPC connection");
                        break SessionEnd::PeerClosed;
                    }
                    Err(err) => {
                        tracing::warn!(endpoint = %endpoint, error = %err, "IPC read error");
                        break SessionEnd::TransportError;
                    }
                }
            }
            outgoing = rx.recv() => {
                match outgoing {
                    Some(first_msg) => {
                        let mut to_send = Vec::with_capacity(2);
                        if matches!(first_msg, UiToDaemon::Search { .. }) {
                            let mut latest = first_msg;
                            while let Ok(queued) = rx.try_recv() {
                                if matches!(queued, UiToDaemon::Search { .. }) {
                                    latest = queued;
                                } else {
                                    to_send.push(latest);
                                    latest = queued;
                                    break;
                                }
                            }
                            to_send.push(latest);
                        } else {
                            to_send.push(first_msg);
                        }
                        let mut write_failed = false;
                        for msg in to_send {
                            if let Err(err) = write_frame(&mut writer, &msg).await {
                                tracing::warn!(
                                    endpoint = %endpoint,
                                    error = %err,
                                    "IPC write error; tearing down session"
                                );
                                write_failed = true;
                                break;
                            }
                        }
                        if write_failed {
                            break SessionEnd::TransportError;
                        }
                    }
                    None => {
                        tracing::debug!(
                            endpoint = %endpoint,
                            "IPC outbound command channel closed; tearing down session"
                        );
                        break SessionEnd::TransportError;
                    }
                }
            }
        }
    };

    cleanup_session(&mut rx, &mut writer, endpoint).await;
    end
}

/// Closes and drains pending outbound commands and performs a bounded graceful shutdown
/// on the write half of the IPC stream.
async fn cleanup_session<W>(
    rx: &mut mpsc::UnboundedReceiver<UiToDaemon>,
    writer: &mut W,
    endpoint: &str,
) where
    W: AsyncWrite + Unpin,
{
    rx.close();
    let mut dropped_commands = 0usize;
    while rx.try_recv().is_ok() {
        dropped_commands += 1;
    }
    if dropped_commands > 0 {
        tracing::debug!(
            endpoint = %endpoint,
            dropped_commands,
            "dropped unsent IPC commands during session cleanup"
        );
    }

    match tokio::time::timeout(SHUTDOWN_TIMEOUT, writer.shutdown()).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            tracing::debug!(
                endpoint = %endpoint,
                error = %err,
                "ignoring IPC writer shutdown error during cleanup"
            );
        }
        Err(_) => {
            tracing::debug!(
                endpoint = %endpoint,
                "IPC writer shutdown timed out during cleanup"
            );
        }
    }
}

#[cfg(windows)]
async fn connect(
    endpoint: &str,
) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    use tokio::net::windows::named_pipe::ClientOptions;

    const ERROR_PIPE_BUSY: i32 = 231;
    const MAX_BUSY_RETRIES: u32 = 3;
    const BUSY_RETRY_DELAY: Duration = Duration::from_millis(50);

    let mut busy_retries = 0;
    loop {
        match ClientOptions::new().open(endpoint) {
            Ok(client) => return Ok(client),
            Err(err)
                if err.raw_os_error() == Some(ERROR_PIPE_BUSY)
                    && busy_retries < MAX_BUSY_RETRIES =>
            {
                busy_retries += 1;
                tokio::time::sleep(BUSY_RETRY_DELAY).await;
            }
            Err(err) => return Err(err),
        }
    }
}

#[cfg(unix)]
async fn connect(endpoint: &str) -> std::io::Result<tokio::net::UnixStream> {
    tokio::net::UnixStream::connect(endpoint).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backoff_doubles_and_caps_at_max() {
        let mut backoff = ReconnectBackoff::new(INITIAL_RETRY_DELAY, MAX_RETRY_DELAY);
        assert_eq!(backoff.consecutive_failures(), 0);

        let expected = [
            Duration::from_millis(100),
            Duration::from_millis(200),
            Duration::from_millis(400),
            Duration::from_millis(800),
            Duration::from_millis(1600),
            Duration::from_millis(2000),
            Duration::from_millis(2000),
        ];

        for (idx, exp) in expected.into_iter().enumerate() {
            assert_eq!(backoff.next_delay(), exp);
            assert_eq!(backoff.consecutive_failures(), (idx + 1) as u32);
        }
    }

    #[test]
    fn backoff_resets_to_initial_delay() {
        let mut backoff = ReconnectBackoff::new(INITIAL_RETRY_DELAY, MAX_RETRY_DELAY);
        let _ = backoff.next_delay();
        let _ = backoff.next_delay();
        assert_eq!(backoff.consecutive_failures(), 2);

        backoff.reset();
        assert_eq!(backoff.consecutive_failures(), 0);
        assert_eq!(backoff.next_delay(), INITIAL_RETRY_DELAY);
    }

    #[tokio::test]
    async fn run_session_sends_register_ui_before_connected() {
        use iced::futures::StreamExt;

        let (client_stream, mut server_stream) = tokio::io::duplex(4096);
        let (mut out_tx, mut out_rx) = iced::futures::channel::mpsc::channel(8);

        let session_task =
            tokio::spawn(async move { run_session(client_stream, "test-ep", &mut out_tx).await });

        let first_msg = read_frame::<_, UiToDaemon>(&mut server_stream)
            .await
            .expect("frame decode")
            .expect("non-eof");
        assert_eq!(first_msg, UiToDaemon::RegisterUi);

        let event = out_rx.next().await.expect("connected event");
        let tx = match event {
            IpcEvent::Connected(tx) => tx,
            other => panic!("expected Connected, got {other:?}"),
        };

        tx.send(UiToDaemon::Ping).unwrap();
        let ping = read_frame::<_, UiToDaemon>(&mut server_stream)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ping, UiToDaemon::Ping);

        drop(server_stream);
        assert_eq!(session_task.await.unwrap(), SessionEnd::PeerClosed);
    }

    #[tokio::test]
    async fn run_session_returns_transport_error_if_register_write_fails() {
        let (client_stream, server_stream) = tokio::io::duplex(16);
        drop(server_stream);

        let (mut out_tx, mut out_rx) = iced::futures::channel::mpsc::channel(8);
        let end = run_session(client_stream, "broken-ep", &mut out_tx).await;
        assert_eq!(end, SessionEnd::TransportError);
        assert!(out_rx.try_recv().is_err());
    }
}
