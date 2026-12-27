//! Pure-Rust Undo/Redo command history for `editor_gpui`.
//! Coalesces gizmo drags and field edits into reversible BRP `SetComponentField` steps.

use engine_ipc::{EditorRequest, FieldValueDto};

pub const DEFAULT_MAX_UNDO_ENTRIES: usize = 128;

#[derive(Debug, Clone)]
pub struct UndoEntry {
    #[allow(dead_code)]
    pub label: String,
    pub entity_bits: u64,
    pub type_path: String,
    pub field_name: String,
    pub before: FieldValueDto,
    pub after: FieldValueDto,
}

impl UndoEntry {
    pub fn to_undo_request(&self) -> EditorRequest {
        EditorRequest::SetComponentField {
            entity_bits: self.entity_bits,
            type_path: self.type_path.clone(),
            field_name: self.field_name.clone(),
            value: self.before.clone(),
        }
    }

    pub fn to_redo_request(&self) -> EditorRequest {
        EditorRequest::SetComponentField {
            entity_bits: self.entity_bits,
            type_path: self.type_path.clone(),
            field_name: self.field_name.clone(),
            value: self.after.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct UndoBatch {
    #[allow(dead_code)]
    pub label: String,
    pub ops: Vec<UndoEntry>,
}

impl UndoBatch {
    pub fn single(entry: UndoEntry) -> Self {
        Self {
            label: entry.label.clone(),
            ops: vec![entry],
        }
    }

    pub fn to_undo_requests(&self) -> Vec<EditorRequest> {
        self.ops.iter().rev().map(UndoEntry::to_undo_request).collect()
    }

    pub fn to_redo_requests(&self) -> Vec<EditorRequest> {
        self.ops.iter().map(UndoEntry::to_redo_request).collect()
    }
}

#[derive(Debug, Clone)]
pub struct UndoStack {
    undo_stack: Vec<UndoBatch>,
    redo_stack: Vec<UndoBatch>,
    max_entries: usize,
}

impl Default for UndoStack {
    fn default() -> Self {
        Self::with_capacity(DEFAULT_MAX_UNDO_ENTRIES)
    }
}

impl UndoStack {
    pub fn with_capacity(max_entries: usize) -> Self {
        Self {
            undo_stack: Vec::new(),
            redo_stack: Vec::new(),
            max_entries: max_entries.max(1),
        }
    }

    pub fn push(&mut self, entry: UndoEntry) {
        self.push_batch(UndoBatch::single(entry));
    }

    pub fn push_batch(&mut self, batch: UndoBatch) {
        if batch.ops.is_empty() {
            return;
        }
        self.redo_stack.clear();
        if self.undo_stack.len() >= self.max_entries {
            self.undo_stack.remove(0);
        }
        self.undo_stack.push(batch);
    }

    pub fn undo_batch(&mut self) -> Option<UndoBatch> {
        let batch = self.undo_stack.pop()?;
        self.redo_stack.push(batch.clone());
        Some(batch)
    }

    pub fn redo_batch(&mut self) -> Option<UndoBatch> {
        let batch = self.redo_stack.pop()?;
        self.undo_stack.push(batch.clone());
        Some(batch)
    }

    #[allow(dead_code)]
    pub fn undo(&mut self) -> Option<UndoEntry> {
        self.undo_batch().and_then(|mut b| b.ops.pop())
    }

    #[allow(dead_code)]
    pub fn redo(&mut self) -> Option<UndoEntry> {
        self.redo_batch().and_then(|mut b| b.ops.pop())
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    #[allow(dead_code)]
    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    #[allow(dead_code)]
    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    #[allow(dead_code)]
    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_entry(label: &str, x0: f32, x1: f32) -> UndoEntry {
        UndoEntry {
            label: label.to_string(),
            entity_bits: 42,
            type_path: "engine_sdk::Transform3D".to_string(),
            field_name: "translation".to_string(),
            before: FieldValueDto::Vec3([x0, 0.0, 0.0]),
            after: FieldValueDto::Vec3([x1, 0.0, 0.0]),
        }
    }

    #[test]
    fn push_undo_redo_roundtrip() {
        let mut stack = UndoStack::default();
        assert!(!stack.can_undo());
        assert!(!stack.can_redo());

        stack.push(sample_entry("Move X", 0.0, 1.5));
        assert!(stack.can_undo());
        assert_eq!(stack.undo_len(), 1);

        let undone = stack.undo().expect("undo entry");
        assert_eq!(undone.label, "Move X");
        assert!(!stack.can_undo());
        assert!(stack.can_redo());

        if let EditorRequest::SetComponentField {
            value: FieldValueDto::Vec3(v),
            ..
        } = undone.to_undo_request()
        {
            assert!((v[0] - 0.0).abs() < 1e-6);
        } else {
            panic!("expected SetComponentField Vec3");
        }

        let redone = stack.redo().expect("redo entry");
        assert_eq!(redone.label, "Move X");
        assert!(stack.can_undo());
        assert!(!stack.can_redo());
    }

    #[test]
    fn new_push_clears_redo_branch() {
        let mut stack = UndoStack::default();
        stack.push(sample_entry("Step 1", 0.0, 1.0));
        stack.push(sample_entry("Step 2", 1.0, 2.0));
        let _ = stack.undo();
        assert_eq!(stack.redo_len(), 1);

        stack.push(sample_entry("Step 3", 1.0, 5.0));
        assert_eq!(stack.redo_len(), 0);
        assert_eq!(stack.undo_len(), 2);
    }

    #[test]
    fn enforces_max_capacity() {
        let mut stack = UndoStack::with_capacity(3);
        for i in 0..5 {
            stack.push(sample_entry(&format!("Step {i}"), i as f32, (i + 1) as f32));
        }
        assert_eq!(stack.undo_len(), 3);
        let top = stack.undo().unwrap();
        assert_eq!(top.label, "Step 4");
        let _ = stack.undo().unwrap();
        let oldest = stack.undo().unwrap();
        assert_eq!(oldest.label, "Step 2");
        assert!(stack.undo().is_none());
    }

    #[test]
    fn batch_undo_redo_reverts_all_entities_atomically() {
        let mut stack = UndoStack::default();
        let ops: Vec<UndoEntry> = (1..=5)
            .map(|id| UndoEntry {
                label: format!("Move {id}"),
                entity_bits: id,
                type_path: "engine_sdk::Transform3D".to_string(),
                field_name: "translation".to_string(),
                before: FieldValueDto::Vec3([0.0, 0.0, 0.0]),
                after: FieldValueDto::Vec3([2.0, 0.0, 0.0]),
            })
            .collect();
        stack.push_batch(UndoBatch {
            label: "Multi Move (5)".to_string(),
            ops,
        });
        assert_eq!(stack.undo_len(), 1);
        let batch = stack.undo_batch().expect("undo batch");
        assert_eq!(batch.to_undo_requests().len(), 5);
        assert_eq!(stack.undo_len(), 0);
        assert_eq!(stack.redo_len(), 1);
        let redone = stack.redo_batch().expect("redo batch");
        assert_eq!(redone.to_redo_requests().len(), 5);
    }
}
