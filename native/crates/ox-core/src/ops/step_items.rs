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
use super::undo_apply::{changed_on_undo, removed_by_undo};
use crate::gio_node::GioNode;
use crate::transfer::{AgreedItem, ChosenItems, ItemMark, NamedPlace, Node};

/// The local items of a step, as they were when it was recorded.
#[derive(Debug, Clone, Default)]
pub struct StepItems {
    /// Each item, by its place.
    marks: HashMap<String, ItemMark>,
    /// The places of those Undo removes.
    removed: HashMap<String, NamedPlace>,
    /// The places of those it renames or moves back. A new version of a file
    /// goes back in place of the old one, as nothing is lost by that.
    put_back: HashMap<String, NamedPlace>,
}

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
        let mut marked = Vec::new();
        if !collect_places(record, &mut marked) {
            marked.clear();
        }
        let removed = removed_by_undo(record);
        if marked.is_empty() && removed.is_empty() {
            return Self::default();
        }
        let noted = on_worker(move || {
            let named = |uris: &[String]| {
                let named = |uri: &String| {
                    let uri = canonical_item(uri);
                    let place = NamedPlace::of(&GioNode::new(&uri))?;
                    Some((uri, place))
                };
                uris.iter().filter_map(named).collect::<HashMap<_, _>>()
            };
            let removed = named(&removed);
            let mark = |uri: String| {
                let uri = canonical_item(&uri);
                let mark = ItemMark::of_local(&GioNode::new(&uri))?;
                Some((uri, mark))
            };
            let marks: HashMap<_, _> = marked.into_iter().filter_map(mark).collect();
            let put_back: Vec<_> = marks
                .keys()
                .filter(|uri| !removed.contains_key(*uri))
                .cloned()
                .collect();
            Ok(Self {
                put_back: named(&put_back),
                marks,
                removed,
            })
        });
        noted.await.unwrap_or_default()
    }

    /// Lets those of `uris` that Undo removes go without a question, whatever
    /// version of each is there by then: only its kind and its folder are
    /// those of the step.
    pub fn take_as_they_are(&self, chosen: &ChosenItems, uris: &[String]) {
        for uri in uris.iter().map(|uri| canonical_item(uri)) {
            if let Some(place) = self.removed.get(&uri) {
                chosen.take_alike(uri, place.clone());
            }
        }
    }

    /// `context`, in which another item in the place of one of these is left
    /// alone, and the user is told. Each is looked at right before it is
    /// touched, and no longer once it has gone: its place is free then for
    /// what a later part of the step puts back there. One the user was shown
    /// and agreed to ([`OperationContext::chosen`]) counts in place of the
    /// step's.
    pub fn guarding(&self, context: OperationContext) -> OperationContext {
        if self.marks.is_empty() {
            return context;
        }
        let protection = context.protection.clone();
        let chosen = context.chosen.clone();
        let put_back = self.put_back.clone();
        let waiting = Mutex::new(self.marks.clone());
        let guard = move |uri: &str| {
            protection.check_item(uri)?;
            let mut waiting = waiting.lock().unwrap_or_else(PoisonError::into_inner);
            let place = canonical_item(uri);
            let Some(mark) = waiting.get(&place) else {
                return Ok(());
            };
            let node = GioNode::new(&place);
            let is_expected = if let Some(agreed) = chosen.agreed_item(&place, &node) {
                agreed == AgreedItem::Same
            } else {
                let is_new_version = |place: &NamedPlace| place.is_file() && place.has_alike(&node);
                mark.is_at(&node) || put_back.get(&place).is_some_and(is_new_version)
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
