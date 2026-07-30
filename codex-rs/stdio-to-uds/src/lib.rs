#![deny(clippy::print_stdout)]

use std::path::Path;

use anyhow::Context;
use codex_uds::UnixStream;
use futures::SinkExt;
use futures::StreamExt;
use tokio::io::AsyncBufReadExt;
use tokio::io::AsyncWriteExt;
use tokio::io::BufReader;
use tokio_tungstenite::tungstenite::Message;

/// Connects to the Unix Domain Socket at `socket_path` and relays data between
/// line-delimited standard input/output and the app-server WebSocket.
pub async fn run(socket_path: &Path) -> anyhow::Result<()> {
    let stream = UnixStream::connect(socket_path)
        .await
        .with_context(|| format!("failed to connect to socket at {}", socket_path.display()))?;
    let (websocket, _response) = tokio_tungstenite::client_async("ws://localhost/", stream)
        .await
        .with_context(|| {
            format!(
                "failed to upgrade socket at {} to WebSocket",
                socket_path.display()
            )
        })?;
    let (mut websocket_writer, mut websocket_reader) = websocket.split();

    let copy_websocket_to_stdout = async {
        let mut stdout = tokio::io::stdout();
        while let Some(frame) = websocket_reader.next().await {
            match frame? {
                Message::Text(text) => {
                    stdout.write_all(text.as_bytes()).await?;
                    stdout.write_all(b"\n").await?;
                    stdout.flush().await?;
                }
                Message::Close(_) => break,
                Message::Binary(_) | Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
            }
        }
        anyhow::Ok(())
    };
    let copy_stdin_to_websocket = async {
        let mut lines = BufReader::new(tokio::io::stdin()).lines();
        while let Some(line) = lines.next_line().await? {
            websocket_writer.send(Message::Text(line.into())).await?;
        }
        websocket_writer.close().await?;
        anyhow::Ok(())
    };

    tokio::try_join!(copy_stdin_to_websocket, copy_websocket_to_stdout)
        .context("failed to relay data between stdio and socket")?;

    Ok(())
}
