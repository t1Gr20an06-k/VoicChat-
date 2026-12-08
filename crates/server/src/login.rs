use std::{
    collections::HashMap,
    net::{IpAddr, Ipv6Addr},
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use anyhow::Result;
use tokio::sync::Semaphore;

const MAX_HASHES: usize = 2;
const MAX_ADDRESSES: usize = 2048;
const MAX_FAILURES: u8 = 4;
const WINDOW: Duration = Duration::from_secs(30);

#[derive(Debug, PartialEq, Eq)]
pub enum Verdict {
    Accepted,
    Denied,
    Throttled,
    Busy,
}

pub struct Login {
    hashes: Arc<Semaphore>,
    dummy_hash: String,
    attempts: Mutex<Attempts>,
}

#[derive(Default)]
struct Attempts(HashMap<IpAddr, Failures>);

struct Failures {
    count: u8,
    expires: Instant,
}

impl Attempts {
    fn throttled(&self, address: IpAddr, now: Instant) -> bool {
        self.0
            .get(&address)
            .is_some_and(|failures| failures.expires > now && failures.count >= MAX_FAILURES)
    }

    fn fail(&mut self, address: IpAddr, now: Instant) {
        if self.0.len() >= MAX_ADDRESSES && !self.0.contains_key(&address) {
            self.0.retain(|_, entry| entry.expires > now);
            if self.0.len() >= MAX_ADDRESSES {
                return; // The global hash limit still covers untracked addresses.
            }
        }
        let failures = self.0.entry(address).or_insert(Failures {
            count: 0,
            expires: now + WINDOW,
        });
        if failures.expires <= now {
            failures.count = 0;
            failures.expires = now + WINDOW;
        }
        failures.count = failures.count.saturating_add(1);
        if failures.count == MAX_FAILURES {
            failures.expires = now + WINDOW;
        }
    }
}

impl Login {
    pub fn new() -> Result<Self> {
        Ok(Self {
            hashes: Arc::new(Semaphore::new(MAX_HASHES)),
            dummy_hash: super::hash_password("dummy verification account")?,
            attempts: Mutex::new(Attempts::default()),
        })
    }

    pub async fn verify(
        &self,
        ip: IpAddr,
        password: String,
        hash: Option<&str>,
    ) -> Result<Verdict> {
        let address = match ip.to_canonical() {
            IpAddr::V6(ip) => IpAddr::V6(Ipv6Addr::from(u128::from(ip) & (u128::MAX << 64))),
            ip => ip,
        };
        {
            let mut attempts = self.attempts.lock().unwrap();
            let now = Instant::now();
            if attempts.throttled(address, now) {
                return Ok(Verdict::Throttled);
            }
            if attempts.0.len() >= MAX_ADDRESSES && !attempts.0.contains_key(&address) {
                attempts.0.retain(|_, entry| entry.expires > now);
                if attempts.0.len() >= MAX_ADDRESSES {
                    return Ok(Verdict::Busy);
                }
            }
        }
        let Ok(permit) = self.hashes.clone().try_acquire_owned() else {
            return Ok(Verdict::Busy);
        };
        let known_user = hash.is_some();
        let hash = hash.unwrap_or(&self.dummy_hash).to_owned();
        let matched = tokio::task::spawn_blocking(move || {
            // Keep the slot while hashing even if the request future is cancelled.
            let _permit = permit;
            super::verify_password(&password, &hash)
        })
        .await??;
        if matched && known_user {
            Ok(Verdict::Accepted)
        } else {
            self.attempts.lock().unwrap().fail(address, Instant::now());
            Ok(Verdict::Denied)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failures_are_limited_per_address_and_penalty_expires() {
        let now = Instant::now();
        let address = "192.0.2.1".parse().unwrap();
        let mut attempts = Attempts::default();
        for _ in 0..MAX_FAILURES {
            assert!(!attempts.throttled(address, now));
            attempts.fail(address, now);
        }
        assert!(attempts.throttled(address, now));
        assert!(!attempts.throttled("192.0.2.2".parse().unwrap(), now));
        assert!(!attempts.throttled(address, now + WINDOW));
    }
}
