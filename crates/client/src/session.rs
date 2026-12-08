use std::sync::{
    atomic::{AtomicBool, AtomicI32, Ordering},
    Mutex,
};

#[derive(Default)]
pub struct Session {
    pub stop: AtomicBool,
    pub connected: AtomicBool,
    pub ever_connected: AtomicBool,
    pub mute: AtomicBool,
    pub ptt: AtomicBool,
    pub ptt_key: AtomicI32,
    pub noise_reduction: AtomicBool,
    pub view: Mutex<View>,
    pub resume_token: Mutex<Option<[u8; 32]>>,
}

#[derive(Default)]
pub struct View {
    pub status: String,
    pub participants: Vec<voicechat_protocol::Participant>,
    pub roster_revision: u64,
    pub volumes: std::collections::HashMap<u32, f32>,
    pub rtt_ms: u128,
}

impl Session {
    pub fn status(&self, text: impl Into<String>) {
        self.view.lock().unwrap().status = text.into();
    }
    pub async fn cancelled(&self) {
        while !self.stop.load(Ordering::Relaxed) {
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn cancellation_finishes_without_network_input() {
        let session = Session::default();
        session.stop.store(true, Ordering::Relaxed);
        tokio::time::timeout(std::time::Duration::from_millis(200), session.cancelled())
            .await
            .unwrap();
    }
}
