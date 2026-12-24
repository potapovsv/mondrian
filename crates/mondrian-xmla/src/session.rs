use crate::{XmlaError, XmlaRequest};
use std::collections::HashMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, SystemTime};
use uuid::Uuid;

pub const DEFAULT_SESSION_TIMEOUT: Duration = Duration::from_secs(30 * 60);

pub trait SessionClock: Send + Sync {
    fn now(&self) -> SystemTime;
}

struct SystemSessionClock;

impl SessionClock for SystemSessionClock {
    fn now(&self) -> SystemTime {
        SystemTime::now()
    }
}

struct SessionEntry {
    expires_at: SystemTime,
}

struct SessionInner {
    entries: Mutex<HashMap<String, SessionEntry>>,
    timeout: Duration,
    clock: Arc<dyn SessionClock>,
}

#[derive(Clone)]
pub struct SessionManager {
    inner: Arc<SessionInner>,
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::new(DEFAULT_SESSION_TIMEOUT)
    }
}

impl SessionManager {
    pub fn new(timeout: Duration) -> Self {
        Self::with_clock(timeout, Arc::new(SystemSessionClock))
    }

    pub fn with_clock(timeout: Duration, clock: Arc<dyn SessionClock>) -> Self {
        Self {
            inner: Arc::new(SessionInner {
                entries: Mutex::new(HashMap::new()),
                timeout,
                clock,
            }),
        }
    }

    pub fn begin(&self) -> String {
        let now = self.inner.clock.now();
        let mut entries = self.lock_entries();
        entries.retain(|_, entry| entry.expires_at > now);
        loop {
            let id = Uuid::new_v4().to_string();
            if entries.contains_key(&id) {
                continue;
            }
            entries.insert(
                id.clone(),
                SessionEntry {
                    expires_at: expiration(now, self.inner.timeout),
                },
            );
            return id;
        }
    }

    pub fn validate(&self, id: &str) -> Result<(), XmlaError> {
        let now = self.inner.clock.now();
        let mut entries = self.lock_entries();
        let Some(entry) = entries.get(id) else {
            return Err(XmlaError::UnknownSession(id.to_owned()));
        };
        if entry.expires_at <= now {
            entries.remove(id);
            return Err(XmlaError::ExpiredSession(id.to_owned()));
        }
        if let Some(entry) = entries.get_mut(id) {
            entry.expires_at = expiration(now, self.inner.timeout);
        }
        Ok(())
    }

    pub fn end(&self, id: &str) -> Result<(), XmlaError> {
        let now = self.inner.clock.now();
        let mut entries = self.lock_entries();
        match entries.get(id) {
            Some(entry) if entry.expires_at <= now => {
                entries.remove(id);
                Err(XmlaError::ExpiredSession(id.to_owned()))
            }
            Some(_) => {
                entries.remove(id);
                Ok(())
            }
            None => Err(XmlaError::UnknownSession(id.to_owned())),
        }
    }

    pub fn session_count(&self) -> usize {
        self.lock_entries().len()
    }

    fn lock_entries(&self) -> MutexGuard<'_, HashMap<String, SessionEntry>> {
        self.inner
            .entries
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }
}

pub(crate) fn establish_session(
    request: &mut XmlaRequest,
    manager: &SessionManager,
) -> Result<Option<crate::SessionHeader>, XmlaError> {
    let Some(session) = request.context().session.clone() else {
        return Ok(None);
    };
    let response = match session.action {
        crate::SessionAction::Begin => crate::SessionHeader {
            action: crate::SessionAction::Begin,
            id: Some(manager.begin()),
        },
        crate::SessionAction::Continue => {
            let id = session.id.unwrap_or_default();
            manager.validate(&id)?;
            crate::SessionHeader {
                action: crate::SessionAction::Continue,
                id: Some(id),
            }
        }
        crate::SessionAction::End => {
            let id = session.id.unwrap_or_default();
            manager.end(&id)?;
            crate::SessionHeader {
                action: crate::SessionAction::End,
                id: Some(id),
            }
        }
    };
    request.context_mut().session = Some(response.clone());
    Ok(Some(response))
}

fn expiration(now: SystemTime, timeout: Duration) -> SystemTime {
    now.checked_add(timeout).unwrap_or(now)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Clone)]
    struct ManualClock {
        now: Arc<Mutex<SystemTime>>,
    }

    impl ManualClock {
        fn new() -> Self {
            Self {
                now: Arc::new(Mutex::new(SystemTime::UNIX_EPOCH)),
            }
        }

        fn advance(&self, duration: Duration) {
            let mut now = self.now.lock().unwrap();
            *now += duration;
        }
    }

    impl SessionClock for ManualClock {
        fn now(&self) -> SystemTime {
            *self.now.lock().unwrap()
        }
    }

    #[test]
    fn generates_random_unique_ids_and_ends_sessions() {
        let manager = SessionManager::new(Duration::from_secs(60));
        let first = manager.begin();
        let second = manager.begin();
        assert_ne!(first, second);
        assert_eq!(
            Uuid::parse_str(&first).unwrap().get_version(),
            Some(uuid::Version::Random)
        );
        manager.validate(&first).unwrap();
        manager.end(&first).unwrap();
        assert!(matches!(
            manager.validate(&first),
            Err(XmlaError::UnknownSession(_))
        ));
        assert_eq!(manager.session_count(), 1);
    }

    #[test]
    fn expires_and_slides_without_sleeping() {
        let clock = Arc::new(ManualClock::new());
        let manager = SessionManager::with_clock(Duration::from_secs(30), clock.clone());
        let id = manager.begin();
        clock.advance(Duration::from_secs(20));
        manager.validate(&id).unwrap();
        clock.advance(Duration::from_secs(20));
        manager.validate(&id).unwrap();
        clock.advance(Duration::from_secs(31));
        assert!(matches!(
            manager.validate(&id),
            Err(XmlaError::ExpiredSession(_))
        ));
        assert_eq!(manager.session_count(), 0);
    }
}
