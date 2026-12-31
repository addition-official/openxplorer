// SPDX-License-Identifier: AGPL-3.0-only
//! Which items a step Undo or Redo takes back is about (OPS-030).
//!
//! A step names its items by where it left them. Until it is taken back,
//! another program can put another item there: a new version renamed over the
//! old one, another folder of the name, or a link above that now leads
//! elsewhere. Undo then put that item in the Recycle Bin, or into another
//! folder, though the step never touched it.

use std::collections::HashMap;
use std::sync::{Mutex, PoisonError};

use super::context::{on_worker, OperationContext, WriteProtection};
use super::resolved_transfer::canonical_item;
use super::undo::UndoRecord;
use super::undo_apply::changed_on_undo;
use crate::gio_node::GioNode;
use crate::transfer::{AgreedItem, ItemMark, Node};

/// The local items of a step, as they were when it was recorded.
#[derive(Debug, Clone, Default)]
pub struct StepItems(HashMap<String, ItemMark>);

/// They are noted a moment after the step is recorded, which is the same step
/// before and after that.
impl PartialEq for StepItems {
    fn eq(&self, _: &Self) -> bool {
        true
    }
}

impl Eq for StepItems {}

impl StepItems {
    /// Notes the items `record` is about, right after the step. None of a
    /// step whose items met each other, which marks them itself
    /// ([`UndoRecord::Expects`]): one place holds several of them in turn
    /// while it is taken back.
    pub async fn of(record: &UndoRecord) -> Self {
        let mut places = Vec::new();
        if !collect_places(record, &mut places) || places.is_empty() {
            return Self::default();
        }
        let noted = on_worker(move || {
            let mark = |uri: String| {
                let uri = canonical_item(&uri);
                let mark = ItemMark::of_local(&GioNode::new(&uri))?;
                Some((uri, mark))
            };
            Ok(Self(places.into_iter().filter_map(mark).collect()))
        });
        noted.await.unwrap_or_default()
    }

    /// `context`, in which another item in the place of one of these is left
    /// alone, and the user is told. Each is looked at right before it is
    /// touched, and no longer once it has gone: its place is free then for
    /// what a later part of the step puts back there. One the user was shown
    /// and agreed to ([`OperationContext::chosen`]) counts in place of the
    /// step's.
    pub fn guarding(&self, context: OperationContext) -> OperationContext {
        if self.0.is_empty() {
            return context;
        }
        let protection = context.protection.clone();
        let chosen = context.chosen.clone();
        let waiting = Mutex::new(self.0.clone());
        let guard = move |uri: &str| {
            protection.check_item(uri)?;
            let mut waiting = waiting.lock().unwrap_or_else(PoisonError::into_inner);
            let place = canonical_item(uri);
            let Some(mark) = waiting.get(&place) else {
                return Ok(());
            };
            let node = GioNode::new(&place);
            let is_expected = match chosen.agreed_item(&place, &node) {
                Some(agreed) => agreed == AgreedItem::Same,
                None => mark.is_at(&node),
            };
            if is_expected {
                return Ok(());
            }
            if node.info(None).is_err_and(|error| error.is_not_found()) {
                waiting.remove(&place);
                return Ok(());
            }
            Err(changed_on_undo(&place))
        };
        OperationContext {
            protection: WriteProtection::new(guard),
            ..context
        }
    }
}

/// Adds where the items are that taking `record` back moves or removes;
/// false when they cannot be told by their places alone.
fn collect_places(record: &UndoRecord, places: &mut Vec<String>) -> bool {
    match record {
        UndoRecord::Rename { renamed_uri, .. } => places.push(renamed_uri.clone()),
        UndoRecord::BatchRename { items } => places.extend(items.iter().map(|item| item.renamed_uri.clone())),
        UndoRecord::Move { items } => places.extend(items.iter().map(|item| item.moved_uri.clone())),
        UndoRecord::Create { uri, .. } => places.push(uri.clone()),
        UndoRecord::Link { links: uris }
        | UndoRecord::Copy { copies: uris }
        | UndoRecord::Duplicate { copies: uris }
        | UndoRecord::Restore { restored: uris } => places.extend(uris.iter().cloned()),
        UndoRecord::Replace { steps, .. } => return steps.iter().all(|step| collect_places(step, places)),
        UndoRecord::Expects { .. } | UndoRecord::Recycled { .. } => return false,
        _ => {}
    }
    true
}
