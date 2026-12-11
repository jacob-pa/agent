use crate::tools::ask_agent::Peer;

/// Starts talking to a peer in the background; the reply reaches the hub as a message.
#[cfg_attr(test, autospy::autospy)]
pub trait Link: crate::MaybeSend + crate::MaybeSync {
    fn start(&self, peer: &Peer);
}
