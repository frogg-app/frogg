//! Daemon-wide broadcasts for a front with no Node worker (`wsServer.broadcast`):
//! frames every client connection receives, such as `daemon_config_changed` and
//! `script_status_update`. With a worker, Node broadcasts these itself.

use std::sync::OnceLock;

use tokio::sync::broadcast;

/// Queued for a connection in place of a frame when broadcasts it had not read yet were
/// dropped. Its picture is then incomplete, so it is closed: the client reconnects and
/// refetches, as with Node's `closeAtOutboundHighWater`. No real frame is empty.
pub const LAGGED: &str = "";

fn sender() -> &'static broadcast::Sender<String> {
    static SENDER: OnceLock<broadcast::Sender<String>> = OnceLock::new();
    SENDER.get_or_init(|| broadcast::channel(256).0)
}

/// Sends an enveloped frame to every subscribed connection.
pub fn send(frame: String) {
    let _ = sender().send(frame);
}

pub fn subscribe() -> broadcast::Receiver<String> {
    sender().subscribe()
}
