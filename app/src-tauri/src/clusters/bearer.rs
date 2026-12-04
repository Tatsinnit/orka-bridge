//! The Orka bearer of one confirmed access, shared by every consumer of that access.
//!
//! A ServiceAccount token Bridge minted is renewed before the server's expiry, and once when
//! Orka rejects it, by minting again for the same confirmed account through the same sign-in.
//! A kubeconfig credential is never renewed here. When renewal is impossible the access is
//! lost: it stays lost until an explicit Use replaces it, and every caller is told so.
use std::{
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex, Weak},
    time::Duration,
};
use tokio::time::Instant;

/// A newly issued token and when the server says it expires.
pub(crate) struct Minted {
    pub token: String,
    pub expires: Instant,
}
/// Why a renewal produced no token.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Refused {
    /// The cluster could not be reached or did not answer; the current token may still work.
    Unreachable,
    /// The sign-in, account, installation or identity no longer matches: renewal is impossible.
    Rejected,
}
pub(crate) type MintFuture<'a> = Pin<Box<dyn Future<Output = Result<Minted, Refused>> + Send + 'a>>;
/// Mints a token for the one account the person confirmed, revalidating it as Use did. A mint
/// guards each token it issues with `guard` before sending it anywhere.
pub(crate) trait Mint: Send + Sync {
    fn mint<'a>(&'a self, guard: Guard<'a>) -> MintFuture<'a>;
}
/// Guards a token a renewal issued before it is first sent, so a reply to a request already
/// under way that echoes it is refused while the renewal is still deciding whether to adopt it.
#[derive(Clone, Copy)]
pub(crate) struct Guard<'a>(&'a Mutex<Current>);
impl Guard<'_> {
    /// Guards `token` until `expires`. False when no guard can be added: it must not be sent.
    pub(crate) fn add(&self, token: &str, expires: Instant) -> bool {
        let now = Instant::now();
        let mut current = self.0.lock().unwrap();
        current.retired.retain(|(_, until)| *until > now);
        if current.lost || current.retired.len() >= RETIRED_LIMIT {
            return false;
        }
        current.retired.push((token.to_owned(), expires));
        true
    }
}
/// The access can no longer authenticate to Orka; it needs reconnecting.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Lost;

/// Renew once this share of a token's lifetime remains, at least this long before expiry.
const RENEW_SHARE: u32 = 5;
const RENEW_MARGIN: Duration = Duration::from_secs(60);
/// An unreachable cluster is retried at this pace until the token actually expires.
const RETRY: Duration = Duration::from_secs(15);
/// A token minted for a rejection and rejected again this soon means renewal cannot help.
const REJECTED_AGAIN: Duration = Duration::from_secs(30);
/// A safety bound on replaced tokens still unexpired at once. Renewal comes well before expiry
/// and a renewal for a rejection is answered at most every `REJECTED_AGAIN`, so a real access
/// stays far below it; reaching it loses the access rather than forgetting a guard.
const RETIRED_LIMIT: usize = 256;

struct Current {
    token: String,
    expires: Option<Instant>,
    renew_at: Option<Instant>,
    /// When this token was minted because Orka rejected the previous one.
    after_rejection: Option<Instant>,
    lost: bool,
    /// Every token this bearer replaced, or a renewal issued but has not adopted, that has not
    /// reached its recorded expiry: the server may still accept one, and a reply that echoes it is
    /// refused like the current one. Only expired ones are pruned; none still valid is dropped.
    retired: Vec<(String, Instant)>,
}
pub(crate) struct Bearer {
    current: Mutex<Current>,
    renewing: tokio::sync::Mutex<()>,
    mint: Option<Arc<dyn Mint>>,
    /// Signalled after each renewal attempt, which may bring the next deadline earlier.
    renewed: Arc<tokio::sync::Notify>,
}
fn renew_point(now: Instant, expires: Instant) -> Instant {
    let life = expires.saturating_duration_since(now);
    let margin = (life / RENEW_SHARE).max(RENEW_MARGIN.min(life / 2));
    expires.checked_sub(margin).unwrap_or(now).max(now)
}
impl Bearer {
    /// A kubeconfig credential, or none: used as is until it expires or is rejected.
    pub(crate) fn fixed(token: String, expires: Option<Instant>) -> Self {
        Self {
            current: Mutex::new(Current {
                token,
                expires,
                renew_at: expires,
                after_rejection: None,
                lost: false,
                retired: Vec::new(),
            }),
            renewing: tokio::sync::Mutex::new(()),
            mint: None,
            renewed: Arc::default(),
        }
    }
    /// A token Bridge minted, renewed by `mint` for as long as it can be.
    pub(crate) fn minted(first: Minted, mint: Arc<dyn Mint>) -> Self {
        let now = Instant::now();
        Self {
            current: Mutex::new(Current {
                renew_at: Some(renew_point(now, first.expires)),
                token: first.token,
                expires: Some(first.expires),
                after_rejection: None,
                lost: false,
                retired: Vec::new(),
            }),
            renewing: tokio::sync::Mutex::new(()),
            mint: Some(mint),
            renewed: Arc::default(),
        }
    }
    /// The current token without renewing; for display-free checks such as echo detection.
    pub(crate) fn peek(&self) -> String {
        self.current.lock().unwrap().token.clone()
    }
    /// The current token and every replaced one not yet past its recorded expiry: what a reply
    /// must not echo. For echo detection only; none of them is ever sent.
    pub(crate) fn echo_guard(&self) -> Vec<String> {
        let now = Instant::now();
        let current = self.current.lock().unwrap();
        std::iter::once(current.token.clone())
            .chain(
                current
                    .retired
                    .iter()
                    .filter(|(_, until)| *until > now)
                    .map(|(token, _)| token.clone()),
            )
            .collect()
    }
    pub(crate) fn renewable(&self) -> bool {
        self.mint.is_some()
    }
    /// True once this access can no longer authenticate: renewal was impossible, or a
    /// credential Bridge cannot renew has expired.
    pub(crate) fn lost(&self) -> bool {
        let current = self.current.lock().unwrap();
        current.lost
            || self.mint.is_none() && current.expires.is_some_and(|at| Instant::now() >= at)
    }
    /// When this bearer next needs attention: its renewal point, or a fixed credential's expiry.
    pub(crate) fn next_check(&self) -> Option<Instant> {
        let current = self.current.lock().unwrap();
        (!current.lost).then_some(current.renew_at).flatten()
    }
    /// The token to send now, renewed first when it is due.
    pub(crate) async fn token(&self) -> Result<String, Lost> {
        {
            let current = self.current.lock().unwrap();
            if current.lost {
                return Err(Lost);
            }
            if current.renew_at.is_none_or(|at| Instant::now() < at) {
                return Ok(current.token.clone());
            }
        }
        self.renew(None).await
    }
    /// Orka rejected `used`. Renews once unless another caller already replaced it; a token
    /// minted for a rejection that is rejected again at once loses the access, so 401s never loop.
    pub(crate) async fn rejected(&self, used: &str) -> Result<String, Lost> {
        self.renew(Some(used)).await
    }
    /// Orka rejected `used`, the token a rejection was just answered with: no renewal can help.
    /// Loses the access if `used` is still current; nothing is minted and nothing is sent again.
    pub(crate) async fn rejected_again(&self, used: &str) {
        let _renewing = self.renewing.lock().await;
        let mut current = self.current.lock().unwrap();
        if current.token == used {
            current.lost = true;
        }
    }
    async fn renew(&self, rejected: Option<&str>) -> Result<String, Lost> {
        let _renewing = self.renewing.lock().await;
        let now = Instant::now();
        {
            let mut current = self.current.lock().unwrap();
            if current.lost {
                return Err(Lost);
            }
            match rejected {
                Some(used) if current.token != used => return Ok(current.token.clone()),
                Some(_)
                    if self.mint.is_none()
                        || current
                            .after_rejection
                            .is_some_and(|at| now.duration_since(at) < REJECTED_AGAIN) =>
                {
                    current.lost = true;
                    return Err(Lost);
                }
                None if current.renew_at.is_none_or(|at| now < at) => {
                    return Ok(current.token.clone())
                }
                _ => {}
            }
            let expired = current.expires.is_some_and(|at| now >= at);
            if self.mint.is_none() {
                // Only a fixed credential's expiry reaches here.
                if expired {
                    current.lost = true;
                    return Err(Lost);
                }
                current.renew_at = current.expires;
                return Ok(current.token.clone());
            }
        }
        let minted = self.mint.as_ref().unwrap().mint(Guard(&self.current)).await;
        let now = Instant::now();
        let mut current = self.current.lock().unwrap();
        // The mint may outlast the token: whether it still works is judged after it.
        let expired = current.expires.is_some_and(|at| now >= at);
        let renewed = match minted {
            Ok(minted) if !minted.token.is_empty() && minted.expires > now => 'adopt: {
                // The adopted token is guarded as the current one from here on.
                current
                    .retired
                    .retain(|(kept, until)| *until > now && *kept != minted.token);
                let still_valid = current.expires.filter(|until| *until > now);
                if let Some(until) = still_valid.filter(|_| current.token != minted.token) {
                    if current.retired.len() >= RETIRED_LIMIT {
                        // Guarding the new token would mean forgetting a valid old one: stop
                        // instead, so nothing more is sent until Use replaces the access.
                        current.lost = true;
                        break 'adopt Err(Lost);
                    }
                    let replaced = std::mem::replace(&mut current.token, minted.token);
                    current.retired.push((replaced, until));
                } else {
                    current.token = minted.token;
                }
                current.renew_at = Some(renew_point(now, minted.expires));
                current.expires = Some(minted.expires);
                current.after_rejection = rejected.is_some().then_some(now);
                Ok(current.token.clone())
            }
            // The current token still works: keep it and try again shortly.
            Err(Refused::Unreachable) if rejected.is_none() && !expired => {
                let retry = now + RETRY;
                current.renew_at = Some(current.expires.map_or(retry, |at| retry.min(at)));
                Ok(current.token.clone())
            }
            _ => {
                current.lost = true;
                Err(Lost)
            }
        };
        self.renewed.notify_one();
        renewed
    }
}
/// Renews `bearer` ahead of each expiry while anything still holds it, so a quiet access is
/// renewed in time and an impossible renewal shows as lost without waiting for a request.
pub(crate) fn keep_renewed(bearer: &Arc<Bearer>) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    let weak: Weak<Bearer> = Arc::downgrade(bearer);
    let renewed = bearer.renewed.clone();
    runtime.spawn(async move {
        loop {
            let Some(at) = weak.upgrade().and_then(|b| b.next_check()) else {
                return;
            };
            // A renewal for a rejection may mint a shorter-lived token: wake to reschedule.
            if tokio::time::timeout_at(at, renewed.notified())
                .await
                .is_ok()
            {
                continue;
            }
            let Some(bearer) = weak.upgrade() else {
                return;
            };
            if bearer.token().await.is_err() {
                return;
            }
        }
    });
}

#[cfg(test)]
#[path = "bearer_tests.rs"]
mod tests;
