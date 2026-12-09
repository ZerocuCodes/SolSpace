//! In-memory store of prepared (unsigned) sends, with exclusive claims for
//! confirmation.

use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use solana_message::Message;
use solana_pubkey::Pubkey;

use super::SendPreview;
use crate::derivation::DerivationScheme;
use crate::WalletError;

/// Previews older than this are dropped (their blockhash is long expired).
const PREVIEW_TTL: Duration = Duration::from_secs(10 * 60);

#[derive(Clone)]
pub(super) struct PreparedSend {
    pub(super) preview: SendPreview,
    pub(super) message: Message,
    pub(super) from: Pubkey,
    pub(super) wallet_id: String,
    pub(super) scheme: DerivationScheme,
    pub(super) last_valid_block_height: u64,
    /// Set with [`super::SendWarning::InsufficientSolForFees`]: never submitted.
    pub(super) blocked: bool,
    /// A confirmation currently owns this preview.
    pub(super) in_flight: bool,
    pub(super) created: Instant,
}

/// Prepared, unsigned sends keyed by preview id. Owned by the caller and
/// shared between [`super::prepare_send`] and [`super::confirm_send`].
#[derive(Default)]
pub struct PreviewStore {
    pub(super) inner: Mutex<HashMap<String, PreparedSend>>,
}

impl PreviewStore {
    pub fn new() -> Self {
        Self::default()
    }

    fn map(&self) -> MutexGuard<'_, HashMap<String, PreparedSend>> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// The recipient of a stored preview.
    pub fn recipient(&self, id: &str) -> Option<String> {
        self.map().get(id).map(|p| p.preview.to.clone())
    }

    pub(super) fn insert(&self, p: PreparedSend) {
        let mut m = self.map();
        m.retain(|_, v| v.in_flight || v.created.elapsed() < PREVIEW_TTL);
        m.insert(p.preview.preview_id.clone(), p);
    }

    /// Atomically takes ownership of a preview for one confirmation.
    pub(super) fn claim(&self, id: &str) -> Result<Claim<'_>, WalletError> {
        let mut m = self.map();
        let p = m.get_mut(id).ok_or(WalletError::NotFound)?;
        if p.in_flight {
            return Err(WalletError::SendInProgress);
        }
        p.in_flight = true;
        Ok(Claim {
            store: self,
            prepared: p.clone(),
            consumed: false,
        })
    }
}

/// Exclusive use of a preview. Dropping it (any early return, or the
/// future being cancelled) releases the preview for a retry; [`Claim::consume`]
/// deletes it.
pub(super) struct Claim<'a> {
    store: &'a PreviewStore,
    pub(super) prepared: PreparedSend,
    consumed: bool,
}

impl Claim<'_> {
    pub(super) fn consume(mut self) {
        self.store.map().remove(&self.prepared.preview.preview_id);
        self.consumed = true;
    }
}

impl Drop for Claim<'_> {
    fn drop(&mut self) {
        if !self.consumed {
            if let Some(p) = self.store.map().get_mut(&self.prepared.preview.preview_id) {
                p.in_flight = false;
            }
        }
    }
}
