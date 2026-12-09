use std::time::Duration;

use iced::futures::SinkExt;
use iced::Subscription;
use kasumi_core::ipc::{read_frame, write_frame, DaemonToUi, UiToDaemon};
use tokio::io::{AsyncRead, AsyncWrite};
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

/// Creates an Iced [`Subscription`] that maintains a persistent IPC connection
/// to the Kasumi daemon, reconnecting with exponential backoff on failure.
pub fn subscription(endpoint: String) -> Subscription<IpcEvent> {
    Subscription::run_with_id(
        ("kasumi-ipc-client", endpoint.clone()),
        iced::stream::channel(64, move |mut output| async move {
            let mut retry_delay = INITIAL_RETRY_DELAY;

            loop {
                match connect(&endpoint).await {
                    Ok(stream) => {
                        tracing::info!("connected to kasumi-daemon at {}", endpoint);
                        retry_delay = INITIAL_RETRY_DELAY;

                        if !run_session(stream, &mut output).await {
                            // UI receiver was dropped; stop the background task.
                            break;
                        }

                        if output.send(IpcEvent::Disconnected).await.is_err() {
                            break;
                        }
                    }
                    Err(err) => {
                        tracing::debug!(
                            "failed to connect to kasumi-daemon at {}: {} (retrying in {:?})",
                            endpoint,
                            err,
                            retry_delay
                        );
                    }
                }

                tokio::time::sleep(retry_delay).await;
                retry_delay = (retry_delay * 2).min(MAX_RETRY_DELAY);
            }
        }),
    )
}

/// Runs the bidirectional frame loop for a single connected IPC stream.
/// Returns `false` if the UI-side channel was closed and the loop should terminate.
async fn run_session<S>(
    stream: S,
    output: &mut iced::futures::channel::mpsc::Sender<IpcEvent>,
) -> bool
where
    S: AsyncRead + AsyncWrite + Unpin,
{
    let (mut reader, mut writer) = tokio::io::split(stream);
    let (tx, mut rx) = mpsc::unbounded_channel::<UiToDaemon>();

    if output.send(IpcEvent::Connected(tx)).await.is_err() {
        return false;
    }

    loop {
        tokio::select! {
            incoming = read_frame::<_, DaemonToUi>(&mut reader) => {
                match incoming {
                    Ok(Some(msg)) => {
                        if output.send(IpcEvent::Message(msg)).await.is_err() {
                            return false;
                        }
                    }
                    Ok(None) => {
                        tracing::info!("kasumi-daemon closed IPC connection");
                        return true;
                    }
                    Err(err) => {
                        tracing::warn!("IPC read error: {}", err);
                        return true;
                    }
                }
            }
            outgoing = rx.recv() => {
                match outgoing {
                    Some(msg) => {
                        if let Err(err) = write_frame(&mut writer, &msg).await {
                            tracing::warn!("IPC write error: {}", err);
                            return true;
                        }
                    }
                    None => {
                        // All senders dropped; reconnect or shut down cleanly.
                        return true;
                    }
                }
            }
        }
    }
}

#[cfg(windows)]
async fn connect(
    endpoint: &str,
) -> std::io::Result<tokio::net::windows::named_pipe::NamedPipeClient> {
    use tokio::net::windows::named_pipe::ClientOptions;

    const ERROR_PIPE_BUSY: i32 = 231;

    loop {
        match ClientOptions::new().open(endpoint) {
            Ok(client) => return Ok(client),
            Err(err) if err.raw_os_error() == Some(ERROR_PIPE_BUSY) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            Err(err) => return Err(err),
        }
    }
}

#[cfg(unix)]
async fn connect(endpoint: &str) -> std::io::Result<tokio::net::UnixStream> {
    tokio::net::UnixStream::connect(endpoint).await
}
