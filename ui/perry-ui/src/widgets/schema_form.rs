//! A form that a JSON Schema makes (WI-058). The pi settings page uses it. WI-059 uses it for
//! the settings of extensions.
//!
//! The host gives the fields (`model::schema_form::build_fields`, with `group`, `warning` and
//! `forced` set), the content of one layer file and the values of the layers below it. The form
//! shows one row for each field: title, description, default, the layer that sets the value now,
//! "Reset" and the control. A search field filters the rows.
//!
//! A value with parts (an object, a list, a map or a union, see `model::schema_form::Node`) shows
//! as inputs: a list has one row for each item with "x" and a "+" button, a map has key and value
//! rows, a union has a type select. "Edit as JSON" switches one value to a text area.
//!
//! The form does not save. It keeps the edits in a [`FormState`]. The host reads
//! [`SchemaForm::to_text`] and writes the file. The form sends [`FormEvent::Changed`] after each
//! edit.

use crate::model::schema_form::{
    Edit, Field, FieldKind, FormState, Node, Seg, Source, apply, brief, default_value, fits,
    get_in, grouped, leaf_text, list_text, parse_json, parse_leaf, parse_number, pointer, source,
    value_text, variant_of,
};
use crate::theme::theme;
use crate::views::settings::common::{muted, rows_card, rows_stack, title};
use crate::widgets::{Changed, Kind, TextInput, button, tip};
use gpui::{
    AnyElement, App, AppContext as _, Context, Div, ElementId, Entity, EventEmitter, IntoElement,
    Render, SharedString, Stateful, Subscription, Window, div, prelude::*, px,
};
use serde_json::{Map, Value};
use std::collections::{HashMap, HashSet};

/// The text of a value that the server hides.
const REDACTED: &str = "<redacted>";

/// What the form needs to know about the layer that it edits.
#[derive(Debug, Clone, Default)]
pub struct FormConfig {
    /// The name of the edited layer in the source marker, for example "This workspace".
    pub here_label: String,
    /// The name of the layer below, for example "Instance". `None` if there is no such layer.
    pub inherited_label: Option<String>,
    /// The sections of the form, in this order. A group that is not here follows after them.
    pub group_order: Vec<String>,
    /// Top-level keys whose lists of the layer below join with the list of this layer. The row
    /// shows both lists.
    pub joined: HashSet<String>,
}

/// What the form tells its host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FormEvent {
    /// A value changed (or was reset or discarded).
    Changed,
}

/// What an input edits.
#[derive(Debug, Clone, PartialEq)]
enum Role {
    /// A top-level number or text field.
    Top,
    /// A JSON text area for the value at `path` (an empty path: the whole field).
    Json,
    /// An input for a text or number node inside a value with parts.
    Leaf { node: Node, in_object: bool },
    /// The key of a new map entry. It is not part of the value.
    NewKey,
}

struct Slot {
    input: Entity<TextInput>,
    role: Role,
    /// The key of the field that the input belongs to.
    field: String,
    path: Vec<Seg>,
    _sub: Subscription,
}

/// An input that a field needs now.
struct Need {
    key: String,
    role: Role,
    path: Vec<Seg>,
    /// The text to show. `None`: the input keeps its own text.
    text: Option<String>,
    placeholder: String,
}

/// The key of the input for the value at a path of a field.
fn slot_key(field: &str, path: &[Seg]) -> String {
    if path.is_empty() {
        field.to_owned()
    } else {
        format!("{field}#{}", pointer(path))
    }
}

/// A value that the form can show as parts, and also as JSON.
fn has_parts(node: &Node) -> bool {
    matches!(node, Node::Object(_) | Node::Array(_) | Node::Map(_))
}

fn is_object_like(node: &Node) -> bool {
    match node {
        Node::Object(_) => true,
        Node::Union(v) => v.iter().any(|v| is_object_like(&v.node)),
        _ => false,
    }
}

fn eid(key: &str, what: &str) -> SharedString {
    format!("{key}:{what}").into()
}

pub struct SchemaForm {
    config: FormConfig,
    fields: Vec<Field>,
    state: FormState,
    /// The values of the layer below (top-level keys). It can have `"<redacted>"` values.
    inherited: Map<String, Value>,
    can_write: bool,
    search: Entity<TextInput>,
    /// A text input for each field that needs one (the key of the field is the map key).
    slots: HashMap<String, Slot>,
    /// A short note under the title of a group (for example the source of an extension).
    group_notes: HashMap<String, String>,
    /// A message for each input whose text is not valid yet.
    errors: HashMap<String, String>,
    /// A message for each "new key" input of a map.
    add_errors: HashMap<String, String>,
    /// The values (the keys of their inputs) that show as JSON text on request.
    json_mode: HashSet<String>,
    /// How many `Changed` events of an input come from the form itself (not from the user).
    skip: HashMap<String, u32>,
    _search_sub: Subscription,
}

impl EventEmitter<FormEvent> for SchemaForm {}

impl SchemaForm {
    pub fn new(config: FormConfig, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| TextInput::single_line("Search settings", cx).clearable());
        let sub = cx.observe(&search, |_, _, cx| cx.notify());
        Self {
            config,
            fields: Vec::new(),
            state: FormState::default(),
            inherited: Map::new(),
            can_write: true,
            search,
            slots: HashMap::new(),
            group_notes: HashMap::new(),
            errors: HashMap::new(),
            add_errors: HashMap::new(),
            json_mode: HashSet::new(),
            skip: HashMap::new(),
            _search_sub: sub,
        }
    }

    // ---- data from the host ----

    /// Set the fields. The inputs are built again.
    pub fn set_fields(&mut self, fields: Vec<Field>, window: &mut Window, cx: &mut Context<Self>) {
        // The same fields as before (a reload): keep the inputs. Text that is not valid stays.
        if self.fields == fields && !self.slots.is_empty() {
            return;
        }
        // Text that is not valid stays for the inputs that are still there.
        let kept: Vec<(String, String)> = self
            .errors
            .keys()
            .filter_map(|k| {
                self.slots
                    .get(k)
                    .map(|s| (k.clone(), s.input.read(cx).text().to_owned()))
            })
            .collect();
        self.fields = fields;
        self.slots.clear();
        self.skip.clear();
        self.add_errors.clear();
        self.sync_inputs(window, cx);
        self.errors.retain(|k, _| self.slots.contains_key(k));
        for (key, text) in kept {
            if let Some(slot) = self.slots.get(&key) {
                *self.skip.entry(key).or_default() += 1;
                slot.input.update(cx, |i, cx| i.set_text(&text, window, cx));
            }
        }
        cx.notify();
    }

    /// Set the notes that show under the title of a group.
    pub fn set_group_notes(&mut self, notes: Vec<(String, String)>, cx: &mut Context<Self>) {
        self.group_notes = notes.into_iter().collect();
        cx.notify();
    }

    /// Set the content of the layer file. The edits go away.
    pub fn set_layer(
        &mut self,
        layer: Map<String, Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state = FormState::new(layer);
        self.errors.clear();
        self.add_errors.clear();
        self.sync_inputs(window, cx);
        cx.notify();
    }

    /// The layer file was saved. The edits that it holds are done.
    pub fn commit_layer(
        &mut self,
        layer: Map<String, Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.commit(layer);
        self.sync_inputs(window, cx);
        cx.notify();
    }

    /// Use a new version of the layer file and keep the edits.
    pub fn rebase_layer(
        &mut self,
        layer: Map<String, Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.state.rebase(layer);
        self.sync_inputs(window, cx);
        cx.notify();
    }

    /// Set the values of the layer below.
    pub fn set_inherited(
        &mut self,
        inherited: Map<String, Value>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.inherited = inherited;
        self.sync_inputs(window, cx);
        cx.notify();
    }

    pub fn set_can_write(&mut self, can_write: bool, cx: &mut Context<Self>) {
        if self.can_write != can_write {
            self.can_write = can_write;
            cx.notify();
        }
    }

    /// Drop all edits.
    pub fn discard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.state.discard();
        self.errors.clear();
        self.add_errors.clear();
        self.sync_inputs(window, cx);
        cx.emit(FormEvent::Changed);
        cx.notify();
    }

    // ---- data for the host ----

    /// `true` if the form has edits or text that is not valid yet. Both are unsaved text.
    pub fn is_dirty(&self) -> bool {
        self.state.is_dirty() || !self.errors.is_empty()
    }

    /// `true` if a field has text that is not valid. The host must not save then.
    pub fn has_errors(&self) -> bool {
        !self.errors.is_empty()
    }

    /// The text of the layer file with the edits.
    pub fn to_text(&self) -> String {
        self.state.to_text()
    }

    pub fn state(&self) -> &FormState {
        &self.state
    }

    // ---- values ----

    fn effective(&self, field: &Field) -> Option<Value> {
        self.state
            .get(&field.path)
            .or_else(|| get_in(&self.inherited, &field.path))
            .or(field.default.as_ref())
            .cloned()
    }

    fn inherited_has(&self, field: &Field) -> bool {
        self.config.inherited_label.is_some() && get_in(&self.inherited, &field.path).is_some()
    }

    fn source_of(&self, field: &Field) -> Source {
        source(
            self.state.get(&field.path).is_some(),
            self.inherited_has(field),
        )
    }

    /// The value that a field with parts shows and edits. The lists that join with the lists of
    /// the layer below show only the list of this layer.
    fn tree_base(&self, field: &Field) -> Option<Value> {
        if self.config.joined.contains(field.top()) {
            self.state.get(&field.path).cloned()
        } else {
            self.effective(field)
        }
    }

    /// The text that an input shows for a field that no one edits now.
    fn input_text(&self, field: &Field) -> String {
        match self.effective(field) {
            Some(Value::String(s)) if s == REDACTED => String::new(),
            Some(value) => value_text(&field.kind, &value),
            None => String::new(),
        }
    }

    /// `true` if the node shows as a JSON text area.
    fn json_shown(&self, key: &str, node: &Node, value: Option<&Value>) -> bool {
        matches!(node, Node::Json(_))
            || value.is_some_and(|v| !fits(node, v))
            || (has_parts(node) && self.json_mode.contains(key))
    }

    /// The inputs that a node needs for a value.
    fn collect_node(
        &self,
        fkey: &str,
        node: &Node,
        value: Option<&Value>,
        path: &mut Vec<Seg>,
        in_object: bool,
        out: &mut Vec<Need>,
    ) {
        let key = slot_key(fkey, path);
        if self.json_shown(&key, node, value) {
            out.push(Need {
                key,
                role: Role::Json,
                path: path.clone(),
                text: Some(
                    value
                        .map(|v| serde_json::to_string_pretty(v).unwrap_or_default())
                        .unwrap_or_default(),
                ),
                placeholder: "JSON".to_owned(),
            });
            return;
        }
        match node {
            Node::Bool | Node::Select(_) | Node::Json(_) => {}
            Node::Text | Node::Number { .. } => out.push(Need {
                key,
                role: Role::Leaf {
                    node: node.clone(),
                    in_object,
                },
                path: path.clone(),
                text: Some(value.map(|v| leaf_text(node, v)).unwrap_or_default()),
                placeholder: match (node, in_object) {
                    (Node::Number { .. }, _) => "A number".to_owned(),
                    (_, true) => "Not set".to_owned(),
                    _ => "Text".to_owned(),
                },
            }),
            Node::Object(props) => {
                for prop in props {
                    path.push(Seg::Key(prop.key.clone()));
                    let child = value.and_then(|v| v.get(&prop.key));
                    self.collect_node(fkey, &prop.node, child, path, true, out);
                    path.pop();
                }
            }
            Node::Array(item) => {
                for (i, child) in value
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .enumerate()
                {
                    path.push(Seg::Idx(i));
                    self.collect_node(fkey, item, Some(child), path, false, out);
                    path.pop();
                }
            }
            Node::Map(item) => {
                out.push(Need {
                    key: format!("{key}@new"),
                    role: Role::NewKey,
                    path: path.clone(),
                    text: None,
                    placeholder: "New key".to_owned(),
                });
                for (k, child) in value.and_then(Value::as_object).into_iter().flatten() {
                    path.push(Seg::Key(k.clone()));
                    self.collect_node(fkey, item, Some(child), path, false, out);
                    path.pop();
                }
            }
            Node::Union(variants) => {
                if let Some(v) = value
                    && let Some(i) = variant_of(variants, v)
                {
                    self.collect_node(fkey, &variants[i].node, value, path, in_object, out);
                }
            }
        }
    }

    /// The inputs that a field needs now.
    fn collect(&self, field: &Field) -> Vec<Need> {
        let mut out = Vec::new();
        let key = field.key();
        match &field.kind {
            FieldKind::Number { .. } | FieldKind::Text => out.push(Need {
                key,
                role: Role::Top,
                path: Vec::new(),
                text: Some(self.input_text(field)),
                placeholder: placeholder(field),
            }),
            FieldKind::Json => out.push(Need {
                key,
                role: Role::Json,
                path: Vec::new(),
                text: Some(self.input_text(field)),
                placeholder: "JSON".to_owned(),
            }),
            FieldKind::Tree(node) => {
                let value = self.tree_base(field);
                self.collect_node(&key, node, value.as_ref(), &mut Vec::new(), false, &mut out);
            }
            FieldKind::Bool | FieldKind::Select(_) => {}
        }
        out
    }

    fn make_slot(
        &self,
        need: &Need,
        field: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Slot {
        let placeholder = need.placeholder.clone();
        let input = cx.new(|cx| match need.role {
            Role::Json => TextInput::editor(&placeholder, 4, cx),
            _ => TextInput::single_line(&placeholder, cx),
        });
        let k = need.key.clone();
        let sub = cx.subscribe_in(&input, window, move |this, _, _: &Changed, window, cx| {
            this.on_input(&k, window, cx)
        });
        Slot {
            input,
            role: need.role.clone(),
            field: field.to_owned(),
            path: need.path.clone(),
            _sub: sub,
        }
    }

    /// Make, drop and fill the inputs of one field. The inputs send `Changed`: the form counts
    /// these events and ignores them.
    fn sync_field(&mut self, field: &Field, window: &mut Window, cx: &mut Context<Self>) {
        let fkey = field.key();
        let needs = self.collect(field);
        let stale: Vec<String> = self
            .slots
            .iter()
            .filter(|(k, s)| s.field == fkey && !needs.iter().any(|n| &n.key == *k))
            .map(|(k, _)| k.clone())
            .collect();
        for key in stale {
            self.slots.remove(&key);
            self.errors.remove(&key);
            self.add_errors.remove(&key);
            self.skip.remove(&key);
        }
        for need in needs {
            // A union can change the node of a path: the old input does not fit then.
            if self
                .slots
                .get(&need.key)
                .is_some_and(|s| s.role != need.role)
            {
                self.slots.remove(&need.key);
                self.errors.remove(&need.key);
                self.skip.remove(&need.key);
            }
            if !self.slots.contains_key(&need.key) {
                let slot = self.make_slot(&need, &fkey, window, cx);
                self.slots.insert(need.key.clone(), slot);
            }
            let Some(text) = need.text else {
                continue;
            };
            // Text that is not valid stays, so that the user can fix it.
            if self.errors.contains_key(&need.key) {
                continue;
            }
            let slot = &self.slots[&need.key];
            let shown = slot.input.read(cx).text().to_owned();
            if shown == text {
                continue;
            }
            // JSON that has another layout but the same value stays as the user typed it.
            if matches!(need.role, Role::Json)
                && let (Ok(a), Ok(b)) = (
                    serde_json::from_str::<Value>(&shown),
                    serde_json::from_str::<Value>(&text),
                )
                && a == b
            {
                continue;
            }
            *self.skip.entry(need.key).or_default() += 1;
            slot.input.update(cx, |i, cx| i.set_text(&text, window, cx));
        }
    }

    /// Put the values into the inputs.
    fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for field in self.fields.clone() {
            self.sync_field(&field, window, cx);
        }
    }

    // ---- edits ----

    fn on_input(&mut self, key: &str, _window: &mut Window, cx: &mut Context<Self>) {
        if let Some(n) = self.skip.get_mut(key)
            && *n > 0
        {
            *n -= 1;
            return;
        }
        let Some(slot) = self.slots.get(key) else {
            return;
        };
        let (role, fkey, path) = (slot.role.clone(), slot.field.clone(), slot.path.clone());
        let text = slot.input.read(cx).text().to_owned();
        if matches!(role, Role::NewKey) {
            self.add_errors.remove(key);
            cx.notify();
            return;
        }
        let Some(field) = self.fields.iter().find(|f| f.key() == fkey).cloned() else {
            return;
        };
        if !self.can_write || field.forced.is_some() {
            return;
        }
        // `Ok(None)`: the value goes away.
        let result: Result<Option<Value>, String> = match &role {
            Role::Top if text.trim().is_empty() => Ok(None),
            Role::Top => match &field.kind {
                FieldKind::Number { integer, min, max } => {
                    parse_number(&text, *integer, *min, *max).map(Some)
                }
                _ => Ok(Some(Value::String(text))),
            },
            Role::Json if path.is_empty() && text.trim().is_empty() => Ok(None),
            Role::Json if text.trim().is_empty() => Err("Enter JSON.".to_owned()),
            Role::Json => parse_json(&text).map(Some),
            Role::Leaf { node, in_object } => parse_leaf(node, &text, *in_object),
            Role::NewKey => return,
        };
        match result {
            Ok(Some(value)) if path.is_empty() => {
                self.errors.remove(key);
                self.state.set(&field.path, value);
            }
            Ok(Some(value)) => {
                self.errors.remove(key);
                if let Err(message) = self.modify(&field, &path, Edit::Set(value)) {
                    self.errors.insert(key.to_owned(), message);
                }
            }
            Ok(None) if path.is_empty() => {
                self.errors.remove(key);
                self.state.reset(&field.path);
            }
            Ok(None) => {
                self.errors.remove(key);
                if let Err(message) = self.modify(&field, &path, Edit::Remove) {
                    self.errors.insert(key.to_owned(), message);
                }
            }
            Err(message) => {
                self.errors.insert(key.to_owned(), message);
            }
        }
        cx.emit(FormEvent::Changed);
        cx.notify();
    }

    /// Change a part of the value of a field. The result goes into the edits of this layer.
    fn modify(&mut self, field: &Field, path: &[Seg], edit: Edit) -> Result<(), String> {
        let mut root = self.tree_base(field).unwrap_or(Value::Null);
        apply(&mut root, path, edit)?;
        self.state.set(&field.path, root);
        Ok(())
    }

    /// A change of the shape of a value (add, remove, move, choose a type). The inputs are made
    /// again, because the items have other places now.
    fn restructure(
        &mut self,
        index: usize,
        path: Vec<Seg>,
        edit: Edit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(field) = self.fields.get(index).cloned() else {
            return;
        };
        if !self.can_write || field.forced.is_some() {
            return;
        }
        // An item at the end changes no place. Other changes move the inputs, so the messages of
        // the field go away.
        let moves = !matches!(edit, Edit::Push(_));
        // A new item at the end gets the focus.
        let new_item = match &edit {
            Edit::Push(_) => {
                let len = self
                    .tree_base(&field)
                    .as_ref()
                    .and_then(|v| crate::model::schema_form::value_at(v, &path))
                    .and_then(Value::as_array)
                    .map_or(0, Vec::len);
                let mut p = path.clone();
                p.push(Seg::Idx(len));
                Some(p)
            }
            _ => None,
        };
        if self.modify(&field, &path, edit).is_err() {
            return;
        }
        if moves {
            let prefix = format!("{}#", field.key());
            self.errors.retain(|k, _| !k.starts_with(&prefix));
        }
        self.sync_field(&field, window, cx);
        if let Some(p) = new_item {
            self.focus_new_input(&field, &p, window, cx);
        }
        cx.emit(FormEvent::Changed);
        cx.notify();
    }

    /// Move the focus to the first input of the value at `path`: the input of a new item or a
    /// new entry. A value without an input (for example an empty object) keeps the focus.
    fn focus_new_input(
        &self,
        field: &Field,
        path: &[Seg],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let base = slot_key(&field.key(), path);
        let nested = format!("{base}/");
        let new_key = format!("{base}@new");
        // The inputs of the field in the order of the layout. The input of the value comes
        // first. The "new key" inputs of a map come after the inputs of its entries.
        let keys: Vec<String> = self
            .collect(field)
            .into_iter()
            .map(|n| n.key)
            .filter(|k| *k == base || *k == new_key || k.starts_with(&nested))
            .collect();
        let key = keys
            .iter()
            .find(|k| !k.ends_with("@new"))
            .or_else(|| keys.first());
        if let Some(slot) = key.and_then(|k| self.slots.get(k)) {
            let handle = slot.input.read(cx).focus_handle.clone();
            window.focus(&handle, cx);
        }
    }

    /// Add the key of the "new key" input to a map.
    fn add_entry(
        &mut self,
        index: usize,
        path: Vec<Seg>,
        value_node: Node,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(field) = self.fields.get(index).cloned() else {
            return;
        };
        if !self.can_write || field.forced.is_some() {
            return;
        }
        let new_key = format!("{}@new", slot_key(&field.key(), &path));
        let Some(slot) = self.slots.get(&new_key) else {
            return;
        };
        let input = slot.input.clone();
        let name = input.read(cx).text().trim().to_owned();
        if name.is_empty() {
            self.add_errors
                .insert(new_key, "Enter a key for the new entry.".to_owned());
            cx.notify();
            return;
        }
        match self.modify(
            &field,
            &path,
            Edit::Insert(name.clone(), default_value(&value_node)),
        ) {
            Err(message) => {
                self.add_errors.insert(new_key, message);
                cx.notify();
            }
            Ok(()) => {
                self.add_errors.remove(&new_key);
                input.update(cx, |i, cx| i.set_text("", window, cx));
                self.sync_field(&field, window, cx);
                let mut added = path.clone();
                added.push(Seg::Key(name));
                self.focus_new_input(&field, &added, window, cx);
                cx.emit(FormEvent::Changed);
                cx.notify();
            }
        }
    }

    /// Show a value as JSON text or as inputs. A value that is not valid JSON yet stays as text.
    fn toggle_json(
        &mut self,
        index: usize,
        key: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(field) = self.fields.get(index).cloned() else {
            return;
        };
        if self.errors.contains_key(&key) {
            return;
        }
        if !self.json_mode.remove(&key) {
            self.json_mode.insert(key);
        }
        self.sync_field(&field, window, cx);
        cx.notify();
    }

    fn set_value(&mut self, index: usize, value: Value, cx: &mut Context<Self>) {
        let Some(field) = self.fields.get(index) else {
            return;
        };
        if !self.can_write || field.forced.is_some() {
            return;
        }
        let path = field.path.clone();
        self.state.set(&path, value);
        cx.emit(FormEvent::Changed);
        cx.notify();
    }

    fn reset(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(field) = self.fields.get(index) else {
            return;
        };
        if !self.can_write || field.forced.is_some() {
            return;
        }
        let (path, key) = (field.path.clone(), field.key());
        self.state.reset(&path);
        let prefix = format!("{key}#");
        self.errors
            .retain(|k, _| *k != key && !k.starts_with(&prefix));
        self.sync_inputs(window, cx);
        cx.emit(FormEvent::Changed);
        cx.notify();
    }

    // ---- render ----

    fn source_chip(&self, source: Source, cx: &App) -> Div {
        let t = theme(cx);
        let (text, color) = match source {
            Source::Here => (self.config.here_label.clone(), t.info),
            Source::Inherited => (
                self.config.inherited_label.clone().unwrap_or_default(),
                t.secondary,
            ),
            Source::Default => ("Default".to_owned(), t.muted),
        };
        div()
            .flex_none()
            .px(px(6.))
            .rounded_md()
            .border_1()
            .border_color(color)
            .text_size(px(11.))
            .text_color(color)
            .child(text)
    }

    fn switch(&self, id: impl Into<ElementId>, on: bool, cx: &App) -> Stateful<Div> {
        let t = theme(cx);
        div()
            .id(id)
            .flex_none()
            .w(px(36.))
            .h(px(20.))
            .px(px(2.))
            .flex()
            .items_center()
            .rounded_full()
            .border_1()
            .border_color(if on { t.primary } else { t.input_border })
            .bg(if on { t.primary } else { t.active })
            .cursor_pointer()
            .when(on, |d| d.justify_end())
            .child(
                div()
                    .size(px(14.))
                    .rounded_full()
                    .bg(if on { t.on_primary } else { t.muted }),
            )
    }

    fn control(&self, index: usize, field: &Field, cx: &mut Context<Self>) -> AnyElement {
        let value = self.effective(field);
        let editable = self.can_write && field.forced.is_none();
        if let Some(forced) = &field.forced {
            return div()
                .text_size(px(14.))
                .child(format!("{} (set by Perry)", brief(forced)))
                .into_any_element();
        }
        match &field.kind {
            FieldKind::Bool => {
                let on = value.as_ref().and_then(Value::as_bool).unwrap_or(false);
                let sw = self.switch(("pi-switch", index), on, cx);
                if editable {
                    sw.on_click(cx.listener(move |this, _, _, cx| {
                        this.set_value(index, Value::Bool(!on), cx)
                    }))
                    .into_any_element()
                } else {
                    sw.opacity(0.6).into_any_element()
                }
            }
            FieldKind::Select(choices) => {
                let mut row = div().flex().flex_row().flex_wrap().gap_1().items_center();
                for (i, c) in choices.iter().enumerate() {
                    let on = value.as_ref() == Some(&c.value);
                    let chip = button(
                        ("pi-choice", index * 100 + i),
                        c.label.clone(),
                        if on { Kind::Primary } else { Kind::Plain },
                        cx,
                    );
                    let v = c.value.clone();
                    row = row.child(if editable {
                        chip.on_click(
                            cx.listener(move |this, _, _, cx| this.set_value(index, v.clone(), cx)),
                        )
                        .into_any_element()
                    } else {
                        chip.opacity(0.6).into_any_element()
                    });
                }
                row.into_any_element()
            }
            FieldKind::Tree(node) => {
                let value = self.tree_base(field);
                self.render_node(
                    index,
                    &field.key(),
                    node,
                    value.as_ref(),
                    &mut Vec::new(),
                    editable,
                    cx,
                )
            }
            _ => self.slot_view(&field.key(), editable, cx),
        }
    }

    /// The input of a key (or a static box with its text if the form is read-only).
    fn slot_view(&self, key: &str, editable: bool, cx: &App) -> AnyElement {
        let t = theme(cx);
        let Some(slot) = self.slots.get(key) else {
            return div().into_any_element();
        };
        if editable {
            slot.input.clone().into_any_element()
        } else {
            div()
                .p_2()
                .rounded_md()
                .border_1()
                .border_color(t.border)
                .bg(t.bg)
                .font_family(crate::theme::CODE_FONT)
                .text_size(px(12.))
                .child(slot.input.read(cx).text().to_owned())
                .into_any_element()
        }
    }

    fn error_line(&self, key: &str, cx: &App) -> Option<Div> {
        let t = theme(cx);
        self.errors.get(key).map(|e| {
            div()
                .text_size(px(12.))
                .text_color(t.error)
                .child(e.clone())
        })
    }

    /// A small button for the rows of a value with parts.
    fn small_button(&self, key: &str, what: &str, label: &'static str, cx: &App) -> Stateful<Div> {
        let id = eid(key, what);
        let selector = id.to_string();
        button(id, label, Kind::Plain, cx)
            .py(px(1.))
            .text_size(px(12.))
            .debug_selector(move || selector)
    }

    /// The inputs of a value with parts. `path` is the place of `value` in the value of the
    /// field.
    #[allow(clippy::too_many_arguments)]
    fn render_node(
        &self,
        index: usize,
        fkey: &str,
        node: &Node,
        value: Option<&Value>,
        path: &mut Vec<Seg>,
        editable: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let t = theme(cx).clone();
        let key = slot_key(fkey, path);
        if self.json_shown(&key, node, value) {
            let mut col = div().flex().flex_col().gap_1();
            // A value that has parts and fits can go back to inputs.
            if editable
                && has_parts(node)
                && value.is_none_or(|v| fits(node, v))
                && !self.errors.contains_key(&key)
            {
                col = col.child(self.json_toggle(index, &key, true, cx));
            }
            let editor = self.slot_view(&key, editable, cx);
            col = match node {
                Node::Json(reason) => col.child(
                    div()
                        .id(eid(&key, "json"))
                        .tooltip(tip(reason.clone()))
                        .child(editor),
                ),
                _ => col.child(editor),
            };
            return col.children(self.error_line(&key, cx)).into_any_element();
        }
        match node {
            Node::Bool => {
                let on = value.and_then(Value::as_bool).unwrap_or(false);
                let sw = self.switch(eid(&key, "switch"), on, cx);
                if editable {
                    let p = path.clone();
                    sw.on_click(cx.listener(move |this, _, window, cx| {
                        this.restructure(index, p.clone(), Edit::Set(Value::Bool(!on)), window, cx)
                    }))
                    .into_any_element()
                } else {
                    sw.opacity(0.6).into_any_element()
                }
            }
            Node::Select(choices) => {
                let mut row = div().flex().flex_row().flex_wrap().gap_1().items_center();
                for (i, c) in choices.iter().enumerate() {
                    let on = value == Some(&c.value);
                    let id = eid(&key, &format!("choice{i}"));
                    let selector = id.to_string();
                    let chip = button(
                        id,
                        c.label.clone(),
                        if on { Kind::Primary } else { Kind::Plain },
                        cx,
                    )
                    .debug_selector(move || selector);
                    row = row.child(if editable {
                        let (p, v) = (path.clone(), c.value.clone());
                        chip.on_click(cx.listener(move |this, _, window, cx| {
                            this.restructure(index, p.clone(), Edit::Set(v.clone()), window, cx)
                        }))
                        .into_any_element()
                    } else {
                        chip.opacity(0.6).into_any_element()
                    });
                }
                row.into_any_element()
            }
            Node::Text | Node::Number { .. } => {
                let mut col = div().flex().flex_col().gap_1();
                col = col.child(self.slot_view(&key, editable, cx));
                col.children(self.error_line(&key, cx)).into_any_element()
            }
            Node::Json(_) => div().into_any_element(),
            Node::Union(variants) => {
                let active = value.and_then(|v| variant_of(variants, v));
                let mut chips = div().flex().flex_row().flex_wrap().gap_1().items_center();
                for (i, variant) in variants.iter().enumerate() {
                    let id = eid(&key, &format!("type{i}"));
                    let selector = id.to_string();
                    let chip = button(
                        id,
                        variant.label.clone(),
                        if active == Some(i) {
                            Kind::Primary
                        } else {
                            Kind::Plain
                        },
                        cx,
                    )
                    .py(px(1.))
                    .text_size(px(12.))
                    .debug_selector(move || selector);
                    chips = chips.child(if editable && active != Some(i) {
                        let (p, v) = (path.clone(), default_value(&variant.node));
                        chip.on_click(cx.listener(move |this, _, window, cx| {
                            this.restructure(index, p.clone(), Edit::Set(v.clone()), window, cx)
                        }))
                        .into_any_element()
                    } else {
                        chip.into_any_element()
                    });
                }
                let mut col = div().flex().flex_col().gap_2().child(chips);
                if let (Some(i), Some(v)) = (active, value) {
                    col = col.child(self.render_node(
                        index,
                        fkey,
                        &variants[i].node,
                        Some(v),
                        path,
                        editable,
                        cx,
                    ));
                }
                col.into_any_element()
            }
            Node::Object(props) => {
                let mut col = div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .pl_3()
                    .border_l_1()
                    .border_color(t.border);
                if editable {
                    col = col.child(self.json_toggle(index, &key, false, cx));
                }
                for prop in props {
                    path.push(Seg::Key(prop.key.clone()));
                    let child = value.and_then(|v| v.get(&prop.key));
                    let body = self.render_node(index, fkey, &prop.node, child, path, editable, cx);
                    path.pop();
                    let mut label = div().flex().flex_col().gap_1().child(
                        div()
                            .text_size(px(12.))
                            .font_weight(gpui::FontWeight::MEDIUM)
                            .child(prop.title.clone()),
                    );
                    if let Some(d) = &prop.description {
                        label = label.child(muted(d.clone(), cx));
                    }
                    col = col.child(label.child(body));
                }
                col.into_any_element()
            }
            Node::Array(item) => {
                let items: &[Value] = value.and_then(Value::as_array).map_or(&[], Vec::as_slice);
                let mut col = div().flex().flex_col().gap_2();
                if editable {
                    col = col.child(self.json_toggle(index, &key, false, cx));
                }
                if items.is_empty() && !editable {
                    col = col.child(muted("No items.", cx));
                }
                for (i, child) in items.iter().enumerate() {
                    path.push(Seg::Idx(i));
                    let body = self.render_node(index, fkey, item, Some(child), path, editable, cx);
                    let item_key = slot_key(fkey, path);
                    let item_path = path.clone();
                    path.pop();
                    let mut row = div()
                        .flex()
                        .flex_row()
                        .gap_2()
                        .items_start()
                        .child(div().flex_1().min_w_0().child(body));
                    if editable {
                        if is_object_like(item) {
                            let p = item_path.clone();
                            row = row.child(self.small_button(&item_key, "up", "↑", cx).on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.restructure(index, p.clone(), Edit::Shift(-1), window, cx)
                                }),
                            ));
                            let p = item_path.clone();
                            row =
                                row.child(self.small_button(&item_key, "down", "↓", cx).on_click(
                                    cx.listener(move |this, _, window, cx| {
                                        this.restructure(
                                            index,
                                            p.clone(),
                                            Edit::Shift(1),
                                            window,
                                            cx,
                                        )
                                    }),
                                ));
                        }
                        row = row.child(self.small_button(&item_key, "remove", "×", cx).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.restructure(index, item_path.clone(), Edit::Remove, window, cx)
                            }),
                        ));
                    }
                    col = col.child(row);
                }
                if editable {
                    let (p, v) = (path.clone(), default_value(item));
                    col = col.child(
                        div().flex().child(
                            self.small_button(&key, "add", "+ Add item", cx)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.restructure(
                                        index,
                                        p.clone(),
                                        Edit::Push(v.clone()),
                                        window,
                                        cx,
                                    )
                                })),
                        ),
                    );
                }
                col.into_any_element()
            }
            Node::Map(item) => {
                let entries = value.and_then(Value::as_object);
                let mut col = div().flex().flex_col().gap_2();
                if editable {
                    col = col.child(self.json_toggle(index, &key, false, cx));
                }
                if entries.is_none_or(|e| e.is_empty()) && !editable {
                    col = col.child(muted("No entries.", cx));
                }
                for (name, child) in entries.into_iter().flatten() {
                    path.push(Seg::Key(name.clone()));
                    let body = self.render_node(index, fkey, item, Some(child), path, editable, cx);
                    let entry_key = slot_key(fkey, path);
                    let entry_path = path.clone();
                    path.pop();
                    let mut row = div().flex().flex_row().gap_2().items_start().child(
                        div()
                            .flex_none()
                            .w(px(140.))
                            .pt(px(8.))
                            .font_family(crate::theme::CODE_FONT)
                            .text_size(px(12.))
                            .overflow_hidden()
                            .child(name.clone()),
                    );
                    row = row.child(div().flex_1().min_w_0().child(body));
                    if editable {
                        row = row.child(self.small_button(&entry_key, "remove", "×", cx).on_click(
                            cx.listener(move |this, _, window, cx| {
                                this.restructure(
                                    index,
                                    entry_path.clone(),
                                    Edit::Remove,
                                    window,
                                    cx,
                                )
                            }),
                        ));
                    }
                    col = col.child(row);
                }
                if editable {
                    let new_key = format!("{key}@new");
                    let (p, node) = (path.clone(), (**item).clone());
                    col = col.child(
                        div()
                            .flex()
                            .flex_row()
                            .gap_2()
                            .items_start()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .child(self.slot_view(&new_key, true, cx)),
                            )
                            .child(self.small_button(&key, "add", "+ Add entry", cx).on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.add_entry(index, p.clone(), node.clone(), window, cx)
                                }),
                            )),
                    );
                    if let Some(e) = self.add_errors.get(&new_key) {
                        col = col.child(
                            div()
                                .text_size(px(12.))
                                .text_color(t.error)
                                .child(e.clone()),
                        );
                    }
                }
                col.into_any_element()
            }
        }
    }

    /// The "Edit as JSON" button of a value with parts (or "Edit as form" when it shows JSON).
    fn json_toggle(&self, index: usize, key: &str, json: bool, cx: &mut Context<Self>) -> Div {
        let k = key.to_owned();
        let label = if json { "Edit as form" } else { "Edit as JSON" };
        div().flex().flex_row().justify_end().child(
            self.small_button(key, "json", label, cx)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.toggle_json(index, k.clone(), window, cx)
                })),
        )
    }

    fn render_row(&self, index: usize, stack: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let field = self.fields[index].clone();
        let source = self.source_of(&field);
        let wide_control = matches!(
            field.kind,
            FieldKind::Json | FieldKind::Tree(_) | FieldKind::Text | FieldKind::Number { .. }
        );
        let stack = stack || matches!(field.kind, FieldKind::Json | FieldKind::Tree(_));
        let can_reset =
            self.can_write && field.forced.is_none() && self.state.get(&field.path).is_some();
        let mut head = div()
            .flex()
            .flex_row()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .text_size(px(14.))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .child(field.title.clone()),
            )
            .child(self.source_chip(
                if field.forced.is_some() {
                    Source::Default
                } else {
                    source
                },
                cx,
            ));
        if can_reset {
            head = head.child(
                button(("pi-reset", index), "Reset", Kind::Plain, cx)
                    .py(px(1.))
                    .text_size(px(11.))
                    .on_click(
                        cx.listener(move |this, _, window, cx| this.reset(index, window, cx)),
                    ),
            );
        }
        let mut meta = Vec::new();
        if let Some(default) = &field.default {
            meta.push(format!("Default: {}", brief(default)));
        }
        meta.push(format!("Key: {}", field.key()));
        let mut text = div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap_1()
            .child(head)
            .children(
                field
                    .description
                    .clone()
                    .map(|d| muted(d, cx).into_any_element()),
            )
            .child(muted(meta.join(" · "), cx));
        if let Some(warning) = &field.warning {
            text = text.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.warn)
                    .child(warning.clone()),
            );
        }
        if let Some(label) = &self.config.inherited_label
            && self.config.joined.contains(field.top())
            && let Some(Value::Array(items)) = get_in(&self.inherited, &field.path)
        {
            text = text.child(muted(
                format!(
                    "{label} list (joined with this list): {}",
                    list_text(&Value::Array(items.clone())).replace('\n', ", ")
                ),
                cx,
            ));
        }
        if !matches!(field.kind, FieldKind::Tree(_))
            && let Some(error) = self.errors.get(&field.key())
        {
            text = text.child(
                div()
                    .text_size(px(12.))
                    .text_color(t.error)
                    .child(error.clone()),
            );
        }
        let control = self.control(index, &field, cx);
        let control = div()
            .flex_none()
            .max_w_full()
            .when(wide_control && !stack, |d| d.w(px(280.)))
            .when(wide_control && stack, |d| d.w_full())
            .child(control);
        div()
            .id(("pi-row", index))
            .px_4()
            .py_3()
            .flex()
            .gap(px(32.))
            .when(stack, |d| d.flex_col().gap_2())
            .when(!stack, |d| d.flex_row().items_center())
            .child(text)
            .child(control)
            .into_any_element()
    }
}

fn placeholder(field: &Field) -> String {
    match &field.default {
        Some(d) => brief(d),
        None => match field.kind {
            FieldKind::Number { .. } => "A number".to_owned(),
            _ => "Not set".to_owned(),
        },
    }
}

impl Render for SchemaForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let stack = rows_stack(window);
        let query = self.search.read(cx).text().to_owned();
        let order: Vec<&str> = self.config.group_order.iter().map(String::as_str).collect();
        let groups = grouped(&self.fields, &query, &order);
        let mut col = div().flex().flex_col().gap_4().child(self.search.clone());
        if groups.is_empty() {
            col = col.child(muted("No setting matches the search.", cx));
        }
        for (name, indexes) in groups {
            let rows = indexes
                .into_iter()
                .map(|i| self.render_row(i, stack, cx))
                .collect();
            let note = self.group_notes.get(&name).cloned();
            col = col.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(title(&name))
                    .when_some(note, |d, note| d.child(muted(note, cx)))
                    .child(rows_card(rows, cx)),
            );
        }
        col
    }
}

#[cfg(test)]
impl SchemaForm {
    /// The key of the input that has the focus.
    pub(crate) fn test_focused_slot(&self, window: &Window, cx: &App) -> Option<String> {
        self.slots
            .iter()
            .find(|(_, s)| s.input.read(cx).focus_handle.is_focused(window))
            .map(|(k, _)| k.clone())
    }

    pub(crate) fn test_keys(&self, cx: &App) -> Vec<String> {
        let query = self.search.read(cx).text().to_owned();
        let order: Vec<&str> = self.config.group_order.iter().map(String::as_str).collect();
        grouped(&self.fields, &query, &order)
            .into_iter()
            .flat_map(|(_, i)| i)
            .map(|i| self.fields[i].key())
            .collect()
    }

    pub(crate) fn test_index(&self, key: &str) -> usize {
        self.fields
            .iter()
            .position(|f| f.key() == key)
            .unwrap_or_else(|| panic!("no field {key}"))
    }

    pub(crate) fn test_set(&mut self, key: &str, value: Value, cx: &mut Context<Self>) {
        let i = self.test_index(key);
        self.set_value(i, value, cx);
    }

    pub(crate) fn test_reset(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) {
        let i = self.test_index(key);
        self.reset(i, window, cx);
    }

    pub(crate) fn test_type(
        &mut self,
        key: &str,
        text: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let input = self.slots[key].input.clone();
        input.update(cx, |i, cx| i.set_text(text, window, cx));
    }

    pub(crate) fn test_search(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |i, cx| i.set_text(text, window, cx));
    }

    pub(crate) fn test_slot_keys(&self, field: &str) -> Vec<String> {
        let mut keys: Vec<String> = self
            .slots
            .iter()
            .filter(|(_, s)| s.field == field)
            .map(|(k, _)| k.clone())
            .collect();
        keys.sort();
        keys
    }

    /// Add, remove or move a part of the value of a field (what the "+", "x" and arrow buttons
    /// do).
    pub(crate) fn test_edit(
        &mut self,
        key: &str,
        path: &[Seg],
        edit: Edit,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let i = self.test_index(key);
        self.restructure(i, path.to_vec(), edit, window, cx);
    }

    /// Type a key in the "new key" input of a map.
    pub(crate) fn test_type_new_key(
        &mut self,
        key: &str,
        path: &[Seg],
        name: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let new_key = format!("{}@new", slot_key(key, path));
        let input = self.slots[&new_key].input.clone();
        input.update(cx, |i, cx| i.set_text(name, window, cx));
    }

    /// Press "+" of a map.
    pub(crate) fn test_add_entry(
        &mut self,
        key: &str,
        path: &[Seg],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let i = self.test_index(key);
        let node = match &self.fields[i].kind {
            FieldKind::Tree(node) => {
                find_node(node, self.tree_base(&self.fields[i]).as_ref(), path)
            }
            _ => None,
        };
        let Some(Node::Map(item)) = node else {
            panic!("no map at the path");
        };
        self.add_entry(i, path.to_vec(), *item, window, cx);
    }

    pub(crate) fn test_add_error(&self, key: &str, path: &[Seg]) -> Option<&str> {
        self.add_errors
            .get(&format!("{}@new", slot_key(key, path)))
            .map(String::as_str)
    }

    pub(crate) fn test_toggle_json(
        &mut self,
        key: &str,
        path: &[Seg],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let i = self.test_index(key);
        self.toggle_json(i, slot_key(key, path), window, cx);
    }

    pub(crate) fn test_source(&self, key: &str) -> Source {
        self.source_of(&self.fields[self.test_index(key)])
    }

    pub(crate) fn test_error(&self, key: &str) -> Option<&str> {
        self.errors.get(key).map(String::as_str)
    }

    pub(crate) fn test_input_text(&self, key: &str, cx: &App) -> String {
        self.slots[key].input.read(cx).text().to_owned()
    }

    pub(crate) fn test_effective(&self, key: &str) -> Option<Value> {
        self.effective(&self.fields[self.test_index(key)])
    }
}

/// The node at a path of a value (used by the tests).
#[cfg(test)]
fn find_node(node: &Node, value: Option<&Value>, path: &[Seg]) -> Option<Node> {
    let Some((first, rest)) = path.split_first() else {
        return Some(node.clone());
    };
    match (node, first) {
        (Node::Object(props), Seg::Key(k)) => {
            let prop = props.iter().find(|p| &p.key == k)?;
            find_node(&prop.node, value.and_then(|v| v.get(k)), rest)
        }
        (Node::Map(item), Seg::Key(k)) => find_node(item, value.and_then(|v| v.get(k)), rest),
        (Node::Array(item), Seg::Idx(i)) => find_node(item, value.and_then(|v| v.get(*i)), rest),
        (Node::Union(variants), _) => {
            let i = variant_of(variants, value?)?;
            find_node(&variants[i].node, value, path)
        }
        _ => None,
    }
}
