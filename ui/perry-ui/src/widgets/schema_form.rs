//! A form that a JSON Schema makes (WI-058). The pi settings page uses it. WI-059 uses it for
//! the settings of extensions.
//!
//! The host gives the fields (`model::schema_form::build_fields`, with `group`, `warning` and
//! `forced` set), the content of one layer file and the values of the layers below it. The form
//! shows one row for each field: title, description, default, the layer that sets the value now,
//! "Reset" and the control. A search field filters the rows.
//!
//! The form does not save. It keeps the edits in a [`FormState`]. The host reads
//! [`SchemaForm::to_text`] and writes the file. The form sends [`FormEvent::Changed`] after each
//! edit.

use crate::model::schema_form::{
    Field, FieldKind, FormState, Source, brief, get_in, grouped, list_text, parse_json, parse_list,
    parse_number, source, value_text,
};
use crate::theme::theme;
use crate::views::settings::common::{muted, rows_card, rows_stack, title};
use crate::widgets::{Changed, Kind, TextInput, button};
use gpui::{
    AnyElement, App, AppContext as _, Context, Div, Entity, EventEmitter, IntoElement, Render,
    Stateful, Subscription, Window, div, prelude::*, px,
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

struct Slot {
    input: Entity<TextInput>,
    _sub: Subscription,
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
    /// A message for each field whose text is not valid yet.
    errors: HashMap<String, String>,
    /// How many `Changed` events of an input come from the form itself (not from the user).
    skip: HashMap<String, u32>,
    _search_sub: Subscription,
}

impl EventEmitter<FormEvent> for SchemaForm {}

fn needs_input(kind: &FieldKind) -> bool {
    matches!(
        kind,
        FieldKind::Number { .. } | FieldKind::Text | FieldKind::StringList | FieldKind::Json
    )
}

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
        // Text that is not valid stays for the fields that are still there.
        let kept: Vec<(String, String)> = self
            .errors
            .keys()
            .filter(|k| fields.iter().any(|f| f.key() == **k))
            .filter_map(|k| {
                self.slots
                    .get(k)
                    .map(|s| (k.clone(), s.input.read(cx).text().to_owned()))
            })
            .collect();
        self.errors
            .retain(|k, _| kept.iter().any(|(key, _)| key == k));
        self.fields = fields;
        self.slots.clear();
        self.skip.clear();
        for field in self.fields.clone() {
            if !needs_input(&field.kind) {
                continue;
            }
            let key = field.key();
            let input = cx.new(|cx| match field.kind {
                FieldKind::StringList => TextInput::editor("One item on each line", 3, cx),
                FieldKind::Json => TextInput::editor("JSON", 4, cx),
                _ => TextInput::single_line(&placeholder(&field), cx),
            });
            let k = key.clone();
            let sub = cx.subscribe_in(&input, window, move |this, _, _: &Changed, window, cx| {
                this.on_input(&k, window, cx)
            });
            self.slots.insert(key, Slot { input, _sub: sub });
        }
        for (key, text) in kept {
            if let Some(slot) = self.slots.get(&key) {
                *self.skip.entry(key).or_default() += 1;
                slot.input.update(cx, |i, cx| i.set_text(&text, window, cx));
            }
        }
        self.sync_inputs(window, cx);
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

    /// The text that an input shows for a field that no one edits now.
    fn input_text(&self, field: &Field) -> String {
        match self.effective(field) {
            Some(Value::String(s)) if s == REDACTED => String::new(),
            Some(value) => value_text(&field.kind, &value),
            None => String::new(),
        }
    }

    /// Put the values into the inputs. The inputs send `Changed`: the form counts these events
    /// and ignores them.
    fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        for field in self.fields.clone() {
            let key = field.key();
            let Some(slot) = self.slots.get(&key) else {
                continue;
            };
            // Text that is not valid stays, so that the user can fix it.
            if self.errors.contains_key(&key) {
                continue;
            }
            let text = self.input_text(&field);
            if slot.input.read(cx).text() == text {
                continue;
            }
            *self.skip.entry(key).or_default() += 1;
            slot.input.update(cx, |i, cx| i.set_text(&text, window, cx));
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
        let Some(field) = self.fields.iter().find(|f| f.key() == key).cloned() else {
            return;
        };
        let Some(slot) = self.slots.get(key) else {
            return;
        };
        if !self.can_write || field.forced.is_some() {
            return;
        }
        let text = slot.input.read(cx).text().to_owned();
        let here = self.state.get(&field.path).is_some();
        let result: Result<Option<Value>, String> = if text.trim().is_empty() {
            match field.kind {
                // An empty list can be a real choice: it hides the list of the layer below.
                FieldKind::StringList
                    if here
                        || get_in(&self.inherited, &field.path)
                            .and_then(Value::as_array)
                            .is_some_and(|a| !a.is_empty()) =>
                {
                    Ok(Some(Value::Array(Vec::new())))
                }
                _ => Ok(None),
            }
        } else {
            match &field.kind {
                FieldKind::Text => Ok(Some(Value::String(text))),
                FieldKind::Number { integer, min, max } => {
                    parse_number(&text, *integer, *min, *max).map(Some)
                }
                FieldKind::StringList => Ok(Some(Value::Array(parse_list(&text)))),
                _ => parse_json(&text).map(Some),
            }
        };
        match result {
            Ok(Some(value)) => {
                self.errors.remove(key);
                self.state.set(&field.path, value);
            }
            Ok(None) => {
                self.errors.remove(key);
                self.state.reset(&field.path);
            }
            Err(message) => {
                self.errors.insert(key.to_owned(), message);
            }
        }
        cx.emit(FormEvent::Changed);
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
        self.errors.remove(&key);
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

    fn switch(&self, id: (&'static str, usize), on: bool, cx: &App) -> Stateful<Div> {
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
        let t = theme(cx).clone();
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
            _ => {
                let Some(slot) = self.slots.get(&field.key()) else {
                    return div().into_any_element();
                };
                if editable {
                    slot.input.clone().into_any_element()
                } else {
                    let text = slot.input.read(cx).text().to_owned();
                    div()
                        .p_2()
                        .rounded_md()
                        .border_1()
                        .border_color(t.border)
                        .bg(t.bg)
                        .font_family(crate::theme::CODE_FONT)
                        .text_size(px(12.))
                        .child(text)
                        .into_any_element()
                }
            }
        }
    }

    fn render_row(&self, index: usize, stack: bool, cx: &mut Context<Self>) -> AnyElement {
        let t = theme(cx).clone();
        let field = self.fields[index].clone();
        let source = self.source_of(&field);
        let wide_control = matches!(
            field.kind,
            FieldKind::Json | FieldKind::StringList | FieldKind::Text | FieldKind::Number { .. }
        );
        let stack = stack || matches!(field.kind, FieldKind::Json | FieldKind::StringList);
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
        if let Some(error) = self.errors.get(&field.key()) {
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
