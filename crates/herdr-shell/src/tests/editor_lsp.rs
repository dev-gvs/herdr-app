//! HERDR: a mod drives a code editor's language features through `EditorState`.
use std::{cell::RefCell, rc::Rc};

use gpui::{Entity, Task, TestAppContext, VisualTestContext};
use gpui_base::input::{EditorState, RopeExt as _, lsp_types};

use crate::{ScriptView, ShellRuntime};

struct Harness {
    context: VisualTestContext,
    view: Entity<ScriptView>,
    editor: Entity<EditorState>,
}

/// `body` is a view whose `this.code` is the editor and whose `this.log` shows up in `log()`.
fn open(cx: &mut TestAppContext, body: &str) -> Harness {
    cx.update(crate::init);
    let runtime = ShellRuntime::new_isolated().expect("runtime");
    cx.update(|cx| runtime.set_global(cx));
    let source = format!(
        r#"
import {{ View, div }} from "gpui-kit";
import {{ Editor, EditorState }} from "gpui-base";
export default class Code extends View {{
  {body}
  render() {{
    return div().size_full().child(Editor.new(this.code).h(240)).child("log=" + this.log.join(","));
  }}
}}
"#
    );
    let view_type = runtime.load_source("code", &source).expect("load");
    let script_view = Rc::new(RefCell::new(None));
    let saved_view = script_view.clone();
    let runtime_for_view = runtime.clone();
    // The real root rather than `draw(element)`: popups are deferred, and only a
    // whole window's draw gets back to them.
    let (_root, context) = cx.add_window_view(move |window, cx| {
        let view = runtime_for_view
            .instantiate_view(&view_type, window, cx)
            .expect("instantiate");
        *saved_view.borrow_mut() = Some(view.clone());
        crate::root::ShellRoot::new(view.into(), window, cx)
    });
    let context = context.clone();
    let view = script_view.borrow_mut().take().expect("the view");
    let editor = runtime.entities().first_editor().expect("editor");
    let mut harness = Harness {
        context,
        view,
        editor,
    };
    harness.draw();
    harness
}

impl Harness {
    fn draw(&mut self) {
        self.context.update(|window, cx| window.draw(cx).clear(cx));
    }

    fn settle(&mut self) {
        self.context.run_until_parked();
        self.draw();
    }

    fn focus(&mut self) {
        let editor = self.editor.clone();
        self.context
            .update(|window, cx| editor.update(cx, |state, cx| state.focus(window, cx)));
        self.settle();
    }

    fn log(&mut self) -> String {
        self.settle();
        let view = self.view.clone();
        let tree = self.context.update(|_, cx| {
            view.read(cx)
                .snapshot()
                .map(crate::snapshot::RenderSnapshot::debug_tree)
                .unwrap_or_default()
        });
        tree.split("log=")
            .nth(1)
            .and_then(|rest| rest.split('"').next())
            .unwrap_or_default()
            .to_owned()
    }

    fn text(&mut self) -> String {
        let editor = self.editor.clone();
        self.context
            .update(|_, cx| editor.read(cx).value().to_string())
    }

    fn cursor(&mut self) -> usize {
        let editor = self.editor.clone();
        self.context.update(|_, cx| editor.read(cx).cursor())
    }

    /// Runs `ask` from inside an editor update, which is where base asks from.
    fn ask<R: 'static>(
        &mut self,
        ask: impl FnOnce(
            &mut EditorState,
            &mut gpui::Window,
            &mut gpui::Context<EditorState>,
        ) -> Task<anyhow::Result<R>>,
    ) -> anyhow::Result<R> {
        let answer = Rc::new(RefCell::new(None));
        let editor = self.editor.clone();
        let slot = answer.clone();
        self.context.update(|window, cx| {
            let task = editor.update(cx, |state, cx| ask(state, window, cx));
            cx.spawn(async move |_| {
                *slot.borrow_mut() = Some(task.await);
            })
            .detach();
        });
        self.settle();
        answer
            .borrow_mut()
            .take()
            .expect("the handler never answered")
    }
}

#[gpui::test]
fn cursor_and_selection_cross_as_lsp_positions(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({ value: "one\ntwo\nthree" });
    const place = (p) => p.line + ":" + p.character;
    this.log.push(this.code.selection() === null ? "none" : "some");
    this.code.set_cursor({ line: 1, character: 2 });
    this.log.push(place(this.code.cursor()));
    this.code.set_selection({ start: { line: 2, character: 4 }, end: { line: 0, character: 1 } });
    const selection = this.code.selection();
    this.log.push(place(selection.start) + "-" + place(selection.end));
    this.code.set_cursor({ line: 99, character: 99 });
    this.log.push(place(this.code.cursor()));
  }
"#,
    );
    assert_eq!(h.log(), "none,1:2,0:1-2:4,2:5");
}

#[gpui::test]
fn the_cursor_event_fires_only_when_the_caret_or_selection_moves(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({ value: "one\ntwo" });
    this.code.on("cursor", (event, cx) => {
      this.log.push(event.position.line + ":" + event.position.character + (event.selection ? "s" : ""));
      cx.notify();
    });
  }
"#,
    );
    assert_eq!(h.log(), "");
    let editor = h.editor.clone();
    h.context
        .update(|_, cx| editor.update(cx, |_, cx| cx.notify()));
    assert_eq!(h.log(), "");
    h.context
        .update(|_, cx| editor.update(cx, |state, cx| state.set_selected_range(4..4, cx)));
    assert_eq!(h.log(), "1:0");
    h.context
        .update(|_, cx| editor.update(cx, |state, cx| state.set_selected_range(4..7, cx)));
    assert_eq!(h.log(), "1:0,1:3s");
}

#[gpui::test]
fn diagnostics_survive_being_stale_unsorted_or_backwards(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({ value: "one\ntwo" });
    const at = (line, a, b) => ({ start: { line, character: a }, end: { line, character: b } });
    this.code.set_diagnostics([
      { range: at(1, 0, 3), severity: 2, message: "second" },
      { range: at(0, 3, 0), severity: 1, message: "first" },
      { range: at(50, 0, 9), message: "past the end" },
    ]);
  }
"#,
    );
    let editor = h.editor.clone();
    h.context.update(|_, cx| {
        let state = editor.read(cx);
        let set = state.diagnostics().expect("a code editor has them");
        assert_eq!(set.len(), 3);
        assert_eq!(set.for_offset(1).expect("first").message.as_ref(), "first");
        assert_eq!(
            set.for_offset(5).expect("second").message.as_ref(),
            "second"
        );
    });
    h.draw();
}

#[gpui::test]
fn diagnostics_follow_edits_until_the_next_set(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({ value: "one two three" });
    const at = (a, b) => ({ start: { line: 0, character: a }, end: { line: 0, character: b } });
    this.code.set_diagnostics([
      { range: at(4, 7), severity: 1, message: "two" },
      { range: at(8, 13), severity: 2, message: "three" },
      { range: at(11, 11), severity: 3, message: "point" },
    ]);
  }
"#,
    );
    let editor = h.editor.clone();
    let ranges = |h: &mut Harness| {
        h.context.update(|_, cx| {
            let set = editor
                .read(cx)
                .diagnostics()
                .expect("a code editor has them");
            set.iter()
                .map(|entry| (entry.message.to_string(), entry.range.clone()))
                .collect::<Vec<_>>()
        })
    };
    h.focus();
    h.context
        .update(|_, cx| editor.update(cx, |state, cx| state.set_selected_range(0..0, cx)));
    h.context.simulate_input("zz");
    h.settle();
    assert_eq!(h.text(), "zzone two three");
    assert_eq!(
        ranges(&mut h),
        [
            ("two".into(), 6..9),
            ("three".into(), 10..15),
            ("point".into(), 13..13)
        ],
        "typing before them moves them along"
    );

    let editor_for_edit = h.editor.clone();
    h.context.update(|window, cx| {
        editor_for_edit.update(cx, |state, cx| {
            let at = |character| lsp_types::Position::new(0, character);
            state
                .apply_lsp_edits(
                    &[lsp_types::TextEdit::new(
                        lsp_types::Range::new(at(9), at(15)),
                        String::new(),
                    )],
                    window,
                    cx,
                )
                .expect("one edit");
        })
    });
    h.settle();
    assert_eq!(h.text(), "zzone two");
    assert_eq!(
        ranges(&mut h),
        [("two".into(), 6..9)],
        "deleting a diagnostic's text drops it, zero-width ones too"
    );
    let original = h.context.update(|_, cx| {
        editor
            .read(cx)
            .diagnostics()
            .expect("set")
            .iter()
            .next()
            .expect("two")
            .diagnostic
            .range
            .clone()
    });
    assert_eq!(
        original.start,
        gpui_base::input::Position::new(0, 4),
        "the server's own range stays as reported, for code action requests"
    );
}

#[gpui::test]
fn a_handler_answers_while_base_is_mid_update_and_may_read_the_editor(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({
      value: "alpha beta",
      lsp: {
        hover: async ({ position }, cx) => {
          this.log.push(this.code.value().length + "@" + position.character);
          await Promise.resolve();
          cx.notify();
          if (position.character === 0) return null;
          if (position.character === 1) throw new Error("server down");
          return { contents: { kind: "markdown", value: "**doc**" } };
        },
      },
    });
  }
"#,
    );
    let provider = h.context.update(|_, cx| {
        h.editor
            .read(cx)
            .lsp()
            .hover_provider
            .clone()
            .expect("hover")
    });
    let ask = |offset: usize| {
        let provider = provider.clone();
        move |state: &mut EditorState,
              window: &mut gpui::Window,
              cx: &mut gpui::Context<EditorState>| {
            provider.hover(state.text(), offset, window, cx)
        }
    };
    let hover = h.ask(ask(6)).expect("answer").expect("a hover");
    assert!(matches!(
        hover.contents,
        lsp_types::HoverContents::Markup(_)
    ));
    assert!(h.ask(ask(0)).expect("answer").is_none());
    assert!(
        h.ask(ask(1)).is_err(),
        "a rejection reaches base as an error"
    );
    assert_eq!(h.log(), "10@6,10@0,10@1");
}

#[gpui::test]
fn a_released_editor_answers_nothing_and_does_not_call_its_handler(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({ value: "x", lsp: { hover: () => { throw new Error("called"); } } });
    this.code.on("cursor", () => this.code.release());
  }
"#,
    );
    let editor = h.editor.clone();
    let provider = h
        .context
        .update(|_, cx| editor.read(cx).lsp().hover_provider.clone().expect("hover"));
    h.context
        .update(|_, cx| editor.update(cx, |state, cx| state.set_selected_range(1..1, cx)));
    h.context.run_until_parked();
    let answer = h.ask(move |state, window, cx| provider.hover(state.text(), 0, window, cx));
    let message = answer.expect_err("nothing left to answer").to_string();
    assert!(message.contains("released"), "{message}");
}

#[gpui::test]
fn the_completion_menu_filters_navigates_and_inserts(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    const at = (line, a, b) => ({ start: { line, character: a }, end: { line, character: b } });
    this.code = EditorState.new({
      value: "first\nfo",
      lsp: {
        completion_triggers: ["."],
        completion: ({ context }, cx) => {
          this.log.push("kind" + context.triggerKind);
          cx.notify();
          return {
            isIncomplete: false,
            items: [
              { label: "zzz", sortText: "3" },
              { label: "fourth", sortText: "2", insertText: "fourth()" },
              {
                label: "focus", sortText: "1",
                textEdit: { range: at(1, 0, 2), newText: "focus" },
                additionalTextEdits: [{ range: at(0, 0, 0), newText: "import x\n" }],
              },
            ],
          };
        },
        completion_accepted: (item, cx) => { this.log.push("accepted-" + item.label); cx.notify(); },
      },
    });
  }
"#,
    );
    let editor = h.editor.clone();
    h.focus();
    h.context
        .update(|_, cx| editor.update(cx, |state, cx| state.set_selected_range(8..8, cx)));
    let invoke = |h: &mut Harness| {
        let editor = h.editor.clone();
        h.context
            .update(|window, cx| editor.update(cx, |state, cx| state.show_completions(window, cx)));
        h.settle();
    };

    invoke(&mut h);
    let open = h
        .context
        .update(|_, cx| editor.read(cx).completion_menu_state().open);
    assert!(open, "the menu opened");

    // `zzz` is filtered out by the typed `fo`, and `focus` sorts first.
    h.context.simulate_keystrokes("down enter");
    h.settle();
    assert_eq!(h.text(), "first\nfourth()");
    assert_eq!(h.cursor(), "first\nfourth()".len());

    let editor = h.editor.clone();
    h.context.update(|window, cx| {
        editor.update(cx, |state, cx| {
            state.set_value("first\nfo", window, cx);
            state.set_selected_range(8..8, cx);
        })
    });
    h.settle();
    invoke(&mut h);
    h.context.simulate_keystrokes("tab");
    h.settle();
    assert_eq!(h.text(), "import x\nfirst\nfocus");
    assert_eq!(
        h.cursor(),
        "import x\nfirst\nfocus".len(),
        "the caret stays on the completion, not on the import"
    );
    assert_eq!(h.log(), "kind1,accepted-fourth,kind1,accepted-focus");
}

#[gpui::test]
fn the_menu_stays_up_while_typing_on_through_its_word(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    const at = (line, a, b) => ({ start: { line, character: a }, end: { line, character: b } });
    this.answered = 0;
    this.code = EditorState.new({
      value: "",
      lsp: {
        completion: async (_, cx) => {
          // Only the first answer comes: the rest stay on their way. Holding the
          // resolver keeps them alive, or the abandoned promise would be freed
          // and read as the mod giving up.
          if (this.answered++ > 0) await new Promise((resolve) => { this.pending = resolve; });
          return [
            { label: "focus", textEdit: { range: at(0, 0, 1), newText: "focus" } },
            { label: "other", textEdit: { range: at(0, 0, 1), newText: "other" } },
          ];
        },
      },
    });
  }
"#,
    );
    let editor = h.editor.clone();
    h.focus();
    h.context.simulate_input("f");
    h.settle();
    let open = h
        .context
        .update(|_, cx| editor.read(cx).completion_menu_state().open);
    assert!(open, "the first key's answer opened the menu");
    h.context.simulate_input("o");
    h.settle();
    let open = h
        .context
        .update(|_, cx| editor.read(cx).completion_menu_state().open);
    assert!(
        open,
        "the second key's answer hasn't come, and the menu is still up"
    );
    h.context.simulate_keystrokes("enter");
    h.settle();
    assert_eq!(
        h.text(),
        "focus",
        "the `o` typed after the answer is inside the replaced range"
    );
}

#[gpui::test]
fn moving_away_closes_the_menu_for_good(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({
      value: "x y",
      lsp: {
        completion: async () => {
          if (this.waiting) await new Promise((resolve) => { this.pending = resolve; });
          this.waiting = true;
          return [{ label: "xylophone" }];
        },
      },
    });
  }
"#,
    );
    let editor = h.editor.clone();
    h.focus();
    h.context
        .update(|_, cx| editor.update(cx, |state, cx| state.set_selected_range(1..1, cx)));
    h.context.simulate_input("y");
    h.settle();
    let open = |h: &mut Harness| {
        let editor = h.editor.clone();
        h.context
            .update(|_, cx| editor.read(cx).completion_menu_state().open)
    };
    assert!(open(&mut h));
    h.context
        .update(|_, cx| editor.update(cx, |state, cx| state.set_selected_range(4..4, cx)));
    h.settle();
    assert!(!open(&mut h));
    h.context.simulate_input("z");
    h.settle();
    assert!(
        !open(&mut h),
        "elsewhere in the text, the old menu doesn't come back with the next key"
    );
}

#[gpui::test]
fn escape_closes_the_menu_and_leaves_the_text(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({
      value: "x",
      lsp: { completion: () => [{ label: "xylophone" }] },
    });
  }
"#,
    );
    let editor = h.editor.clone();
    h.focus();
    h.context
        .update(|_, cx| editor.update(cx, |state, cx| state.set_selected_range(1..1, cx)));
    h.context
        .update(|window, cx| editor.update(cx, |state, cx| state.show_completions(window, cx)));
    h.settle();
    h.context.simulate_keystrokes("escape");
    h.settle();
    assert_eq!(h.text(), "x");
    let open = h
        .context
        .update(|_, cx| editor.read(cx).completion_menu_state().open);
    assert!(!open);
}

#[gpui::test]
fn typing_after_escape_leaves_the_menu_closed(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({
      value: "",
      lsp: {
        completion: async () => {
          if (this.waiting) await new Promise((resolve) => { this.pending = resolve; });
          this.waiting = true;
          return [{ label: "xylophone" }];
        },
      },
    });
  }
"#,
    );
    let open = |h: &mut Harness| {
        let editor = h.editor.clone();
        h.context
            .update(|_, cx| editor.read(cx).completion_menu_state().open)
    };
    h.focus();
    h.context.simulate_input("x");
    h.settle();
    assert!(open(&mut h));
    h.context.simulate_keystrokes("escape");
    h.settle();
    h.context.simulate_input("y");
    h.settle();
    assert!(
        !open(&mut h),
        "the next key in the same word doesn't bring back a menu escape closed"
    );
    assert_eq!(h.text(), "xy");
}

/// A provider that answers its first request at once and leaves every later
/// one on its way, so a test sees what the menu shows while it waits.
const SLOW_AFTER_FIRST: &str = r#"
  init() {
    this.log = [];
    this.code = EditorState.new({
      value: "",
      lsp: {
        completion: async () => {
          // Holding the resolver keeps the promise alive; a freed one reads as
          // the mod giving up.
          if (this.waiting) await new Promise((resolve) => { this.pending = resolve; });
          this.waiting = true;
          return [
            { label: "fax", sortText: "1" },
            { label: "focus", sortText: "2" },
          ];
        },
      },
    });
  }
"#;

fn menu_open(h: &mut Harness) -> bool {
    let editor = h.editor.clone();
    h.context
        .update(|_, cx| editor.read(cx).completion_menu_state().open)
}

#[gpui::test]
fn the_kept_menu_narrows_to_the_longer_word(cx: &mut TestAppContext) {
    let mut h = open(cx, SLOW_AFTER_FIRST);
    h.focus();
    h.context.simulate_input("f");
    h.settle();
    assert!(menu_open(&mut h));
    h.context.simulate_input("o");
    h.settle();
    assert!(
        menu_open(&mut h),
        "the next answer hasn't come, and the menu is still up"
    );
    h.context.simulate_keystrokes("enter");
    h.settle();
    assert_eq!(
        h.text(),
        "focus",
        "`fax` no longer matches `fo`, so `focus` is first"
    );
}

#[gpui::test]
fn a_character_outside_the_word_closes_the_menu(cx: &mut TestAppContext) {
    let mut h = open(cx, SLOW_AFTER_FIRST);
    h.focus();
    h.context.simulate_input("f");
    h.settle();
    assert!(menu_open(&mut h));
    h.context.simulate_input(" ");
    h.settle();
    assert!(!menu_open(&mut h));
}

#[gpui::test]
fn a_paste_closes_the_menu(cx: &mut TestAppContext) {
    let mut h = open(cx, SLOW_AFTER_FIRST);
    h.focus();
    h.context.simulate_input("f");
    h.settle();
    assert!(menu_open(&mut h));
    h.context
        .update(|_, cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string("o".into())));
    h.context.simulate_keystrokes("ctrl-v");
    h.settle();
    assert_eq!(h.text(), "fo");
    assert!(
        !menu_open(&mut h),
        "only typing keeps the menu, even when the paste continues its word"
    );
}

/// Answers at once, logging each request; `incomplete` is the list's `isIncomplete`.
fn counting_provider(incomplete: bool) -> String {
    format!(
        r#"
  init() {{
    this.log = [];
    this.code = EditorState.new({{
      value: "",
      lsp: {{
        completion: (_, cx) => {{
          this.log.push("ask");
          cx.notify();
          return {{
            isIncomplete: {incomplete},
            items: [
              {{ label: "fax", sortText: "1" }},
              {{ label: "focus", sortText: "2" }},
              {{ label: "fob", sortText: "3" }},
            ],
          }};
        }},
      }},
    }});
  }}
"#
    )
}

#[gpui::test]
fn a_complete_list_narrows_without_asking_again(cx: &mut TestAppContext) {
    let mut h = open(cx, &counting_provider(false));
    h.focus();
    h.context.simulate_input("f");
    h.settle();
    h.context.simulate_input("o");
    h.settle();
    assert!(menu_open(&mut h));
    assert_eq!(h.log(), "ask", "the first answer said it was complete");
    h.context.simulate_keystrokes("enter");
    h.settle();
    assert_eq!(h.text(), "focus");
}

#[gpui::test]
fn an_incomplete_list_asks_again_as_the_word_grows(cx: &mut TestAppContext) {
    let mut h = open(cx, &counting_provider(true));
    h.focus();
    h.context.simulate_input("f");
    h.settle();
    h.context.simulate_input("o");
    h.settle();
    assert_eq!(h.log(), "ask,ask");
}

#[gpui::test]
fn the_item_picked_with_the_arrows_stays_picked_through_a_new_answer(cx: &mut TestAppContext) {
    let mut h = open(cx, &counting_provider(true));
    h.focus();
    h.context.simulate_input("f");
    h.settle();
    h.context.simulate_keystrokes("down down");
    h.settle();
    h.context.simulate_input("o");
    h.settle();
    assert_eq!(h.log(), "ask,ask");
    h.context.simulate_keystrokes("enter");
    h.settle();
    assert_eq!(
        h.text(),
        "fob",
        "`fob` is second once `fax` is filtered out, and still picked"
    );
}

/// Accepts `item` with `key`, the caret after the `f` of `fxyz`.
fn accept_over_word(cx: &mut TestAppContext, item: &str, key: &str) -> String {
    let mut h = open(
        cx,
        &format!(
            r#"
  init() {{
    this.log = [];
    const at = (line, a, b) => ({{ start: {{ line, character: a }}, end: {{ line, character: b }} }});
    this.code = EditorState.new({{ value: "fxyz", lsp: {{ completion: () => [{item}] }} }});
  }}
"#
        ),
    );
    let editor = h.editor.clone();
    h.focus();
    h.context
        .update(|_, cx| editor.update(cx, |state, cx| state.set_selected_range(1..1, cx)));
    h.context
        .update(|window, cx| editor.update(cx, |state, cx| state.show_completions(window, cx)));
    h.settle();
    assert!(menu_open(&mut h));
    h.context.simulate_keystrokes(key);
    h.settle();
    h.text()
}

const INSERT_OR_REPLACE: &str = r#"{ label: "focus", textEdit: { newText: "focus", insert: at(0, 0, 1), replace: at(0, 0, 4) } }"#;

#[gpui::test]
fn enter_keeps_the_rest_of_the_word(cx: &mut TestAppContext) {
    assert_eq!(accept_over_word(cx, INSERT_OR_REPLACE, "enter"), "focusxyz");
}

#[gpui::test]
fn tab_replaces_the_rest_of_the_word(cx: &mut TestAppContext) {
    assert_eq!(accept_over_word(cx, INSERT_OR_REPLACE, "tab"), "focus");
}

#[gpui::test]
fn enter_keeps_the_rest_of_the_word_for_an_item_without_its_own_range(cx: &mut TestAppContext) {
    assert_eq!(
        accept_over_word(cx, r#"{ label: "focus" }"#, "enter"),
        "focusxyz"
    );
}

#[gpui::test]
fn tab_replaces_the_word_for_an_item_without_its_own_range(cx: &mut TestAppContext) {
    assert_eq!(
        accept_over_word(cx, r#"{ label: "focus", insertText: "focus()" }"#, "tab"),
        "focus()"
    );
}

#[gpui::test]
fn code_actions_get_their_diagnostics_and_run_through_the_mod(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    const at = (line, a, b) => ({ start: { line, character: a }, end: { line, character: b } });
    this.code = EditorState.new({
      value: "let x = 1",
      lsp: {
        code_actions: ({ range, context }, cx) => {
          this.log.push("for-" + context.diagnostics.map((d) => d.data.id).join("+"));
          cx.notify();
          return [
            { title: "Run", command: "do.it", arguments: [] },
            { title: "Nope", disabled: { reason: "no" } },
            { title: "Rename", edit: { changes: { "file:///a": [{ range: at(0, 4, 5), newText: "y" }] } } },
          ];
        },
        perform_code_action: (action, cx) => {
          this.log.push("run-" + action.title);
          cx.notify();
          if (action.edit) this.code.apply_edits(action.edit.changes["file:///a"]);
        },
      },
    });
    this.code.set_diagnostics([
      { range: at(0, 4, 5), severity: 1, message: "unused", data: { id: 7 } },
      { range: at(0, 8, 9), severity: 2, message: "far", data: { id: 8 } },
    ]);
  }
"#,
    );
    let editor = h.editor.clone();
    h.focus();
    h.context
        .update(|_, cx| editor.update(cx, |state, cx| state.set_selected_range(5..5, cx)));
    h.context.update(|window, cx| {
        editor.update(cx, |state, cx| state.handle_code_action_trigger(window, cx))
    });
    h.settle();
    let titles: Vec<String> = h.context.update(|_, cx| {
        editor
            .read(cx)
            .code_action_menu_state()
            .items
            .iter()
            .map(|item| item.action.title.clone())
            .collect()
    });
    assert_eq!(titles, ["Run", "Rename"], "a disabled action isn't offered");
    h.context.simulate_keystrokes("down enter");
    h.settle();
    assert_eq!(h.text(), "let y = 1");
    assert_eq!(h.log(), "for-7,run-Rename");
}

fn definition_source(show_document: &str) -> String {
    format!(
        r#"
  init() {{
    this.log = [];
    const at = (line, a, b) => ({{ start: {{ line, character: a }}, end: {{ line, character: b }} }});
    this.code = EditorState.new({{
      value: "one\ntwo\nthree",
      lsp: {{
        definition: () => ({{ uri: "file:///other.kt", range: at(2, 0, 5) }}),
        {show_document}
      }},
    }});
  }}
"#
    )
}

fn go_to_definition(h: &mut Harness) {
    let editor = h.editor.clone();
    h.focus();
    h.context
        .update(|_, cx| editor.update(cx, |state, cx| state.set_selected_range(1..1, cx)));
    h.context.update(|window, cx| {
        editor.update(cx, |state, cx| state.go_to_definition_at_cursor(window, cx))
    });
    h.settle();
}

#[gpui::test]
fn a_mod_can_show_a_followed_definition_itself(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        &definition_source(
            r#"show_document: (params, cx) => { this.log.push(params.uri + "@" + params.selection.start.line + this.code.value().length); cx.notify(); return true; },"#,
        ),
    );
    go_to_definition(&mut h);
    assert_eq!(h.cursor(), 1, "the mod showed it, so the editor stays put");
    assert_eq!(h.log(), "file:///other.kt@213");
}

#[gpui::test]
fn the_editor_jumps_when_the_mod_declines_or_has_no_hook(cx: &mut TestAppContext) {
    let mut declined = open(cx, &definition_source("show_document: async () => false,"));
    go_to_definition(&mut declined);
    assert_eq!(declined.cursor(), "one\ntwo\nthree".len());
}

#[gpui::test]
fn edits_read_against_the_old_text_undo_as_one_and_keep_the_caret(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    const at = (line, a, b) => ({ start: { line, character: a }, end: { line, character: b } });
    this.code = EditorState.new({ value: "abc\ndef" });
    this.code.on("change", (_, cx) => { this.log.push("change"); cx.notify(); });
    this.code.set_cursor({ line: 1, character: 1 });
    this.code.apply_edits([
      { range: at(1, 2, 3), newText: "F" },
      { range: at(0, 0, 0), newText: "1" },
      { range: at(0, 0, 0), newText: "2" },
    ]);
    const caret = this.code.cursor();
    this.log.push(caret.line + ":" + caret.character);
    try {
      this.code.apply_edits([{ range: at(0, 0, 2), newText: "" }, { range: at(0, 1, 3), newText: "" }]);
    } catch (error) {
      this.log.push("overlap");
    }
  }
"#,
    );
    assert_eq!(h.text(), "12abc\ndeF");
    assert_eq!(h.log(), "1:1,overlap,change");
    let editor = h.editor.clone();
    h.focus();
    assert_eq!(
        h.context.update(|_, cx| editor
            .read(cx)
            .text()
            .offset_to_position(editor.read(cx).cursor())
            .line),
        1
    );
    h.context.simulate_keystrokes("ctrl-z");
    h.settle();
    assert_eq!(h.text(), "abc\ndef", "undo reverts the whole batch");
}

#[gpui::test]
fn a_misnamed_handler_is_refused(cx: &mut TestAppContext) {
    cx.update(crate::init);
    let runtime = ShellRuntime::new_isolated().expect("runtime");
    cx.update(|cx| runtime.set_global(cx));
    for (lsp, wanted) in [
        ("{ hoover: () => null }", "unknown lsp handler `hoover`"),
        ("{ code_actions: () => [] }", "perform_code_action"),
    ] {
        let source = format!(
            r#"
import {{ View }} from "gpui-kit";
import {{ EditorState }} from "gpui-base";
export default class Code extends View {{
  init() {{ this.code = EditorState.new({{ lsp: {lsp} }}); }}
  render() {{ return "x"; }}
}}
"#
        );
        let view_type = runtime.load_source("code", &source).expect("load");
        let window = cx.add_empty_window();
        let failure = window
            .update(|window, cx| runtime.instantiate(&view_type, window, cx))
            .err()
            .expect("init threw");
        assert!(failure.to_string().contains(wanted), "{failure}");
    }
}

#[gpui::test]
fn popups_draw_over_the_editor_without_disturbing_it(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({ value: "one\ntwo" });
    this.code.set_diagnostics([
      { range: { start: { line: 0, character: 0 }, end: { line: 0, character: 3 } }, severity: 1, message: "bad" },
    ]);
  }
"#,
    );
    let editor = h.editor.clone();
    h.context.update(|_, cx| {
        editor.update(cx, |state, cx| {
            let entry = state
                .diagnostics()
                .and_then(|set| set.for_offset(0))
                .cloned()
                .expect("diagnostic");
            state.present_diagnostic(entry, cx);
            state.present_hover(
                0..3,
                lsp_types::Hover {
                    contents: lsp_types::HoverContents::Markup(lsp_types::MarkupContent {
                        kind: lsp_types::MarkupKind::Markdown,
                        value: "**doc**".into(),
                    }),
                    range: None,
                },
                cx,
            );
        })
    });
    h.settle();
    h.draw();
    assert_eq!(h.text(), "one\ntwo");
}

#[gpui::test]
fn zero_width_diagnostic_never_inverts_and_set_value_clears_diagnostics(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    const at = (a, b) => ({ start: { line: 0, character: a }, end: { line: 0, character: b } });
    this.code = EditorState.new({ value: "hello world" });
    this.code.set_diagnostics([
      { range: at(0, 0), severity: 1, message: "bof" },
      { range: at(5, 5), severity: 2, message: "mid" },
    ]);
  }
"#,
    );
    let editor = h.editor.clone();
    h.focus();
    h.context
        .update(|_, cx| editor.update(cx, |state, cx| state.set_selected_range(5..5, cx)));
    h.context.simulate_input("xy");
    h.settle();
    h.context.update(|_, cx| {
        let set = editor.read(cx).diagnostics().expect("diagnostics");
        for entry in set.iter() {
            assert!(
                entry.range.start <= entry.range.end,
                "inverted diagnostic range: {:?}",
                entry.range
            );
        }
        assert_eq!(set.len(), 2);
    });

    // Present a diagnostic popover, then verify set_diagnostics clears it.
    h.context.update(|_, cx| {
        editor.update(cx, |state, cx| {
            let entry = state.diagnostics().unwrap().iter().next().unwrap().clone();
            state.present_diagnostic(entry, cx);
        });
    });
    assert!(h.context.update(|_, cx| editor.read(cx).diagnostic_popover().is_some()));
    h.context.update(|window, cx| {
        editor.update(cx, |state, cx| {
            state.set_value("brand new file", window, cx);
        });
    });
    h.settle();
    h.context.update(|_, cx| {
        let state = editor.read(cx);
        assert_eq!(state.diagnostics().expect("set").len(), 0);
        assert!(state.diagnostic_popover().is_none());
    });
}

#[gpui::test]
fn zero_match_complete_list_closes_overlay_for_ctrl_space_and_code_actions(
    cx: &mut TestAppContext,
) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({
      value: "",
      lsp: {
        completion: (_, cx) => {
          this.log.push("comp");
          cx.notify();
          return [{ label: "focus" }];
        },
        code_actions: () => [{ title: "Fix it" }],
        perform_code_action: (action, cx) => {
          this.log.push("act-" + action.title);
          cx.notify();
        },
      },
    });
  }
"#,
    );
    let editor = h.editor.clone();
    h.focus();
    h.context.simulate_input("f");
    h.settle();
    assert!(menu_open(&mut h));
    h.context.simulate_input("z");
    h.settle();
    assert!(
        !menu_open(&mut h),
        "zero-match complete list closes the overlay in gpui-base too"
    );

    // Ctrl+Space still works instead of bailing on a stale `open` flag.
    h.context
        .update(|window, cx| editor.update(cx, |state, cx| state.show_completions(window, cx)));
    h.settle();
    assert_eq!(h.log(), "comp,comp");

    // Reopen completions on `f`, then open code actions directly while completions are open.
    h.context.update(|window, cx| {
        editor.update(cx, |state, cx| {
            state.set_value("", window, cx);
        });
    });
    h.settle();
    h.context.simulate_input("f");
    h.settle();
    assert!(menu_open(&mut h));
    h.context.update(|window, cx| {
        editor.update(cx, |state, cx| state.handle_code_action_trigger(window, cx))
    });
    h.settle();
    assert!(!menu_open(&mut h), "code actions closed completions");
    h.context.simulate_keystrokes("enter");
    h.settle();
    assert_eq!(h.log(), "comp,comp,comp,act-Fix it");
}

#[gpui::test]
fn backspace_keeps_completion_menu_open_within_the_word(cx: &mut TestAppContext) {
    let mut h = open(cx, &counting_provider(false));
    h.focus();
    h.context.simulate_input("f");
    h.settle();
    h.context.simulate_input("o");
    h.settle();
    assert!(menu_open(&mut h));
    h.context.simulate_keystrokes("backspace");
    h.settle();
    assert_eq!(h.text(), "f");
    assert!(menu_open(&mut h), "backspacing into the word keeps menu open");
    assert_eq!(h.log(), "ask", "complete list re-widens without asking again");
    h.context.simulate_keystrokes("enter");
    h.settle();
    assert_eq!(h.text(), "fax", "`fax` reappeared at the top");

    // Backspacing the last char of the word closes the menu.
    h.context.update(|window, cx| {
        let editor = h.editor.clone();
        editor.update(cx, |state, cx| state.set_value("", window, cx));
    });
    h.settle();
    h.context.simulate_input("f");
    h.settle();
    assert!(menu_open(&mut h));
    h.context.simulate_keystrokes("backspace");
    h.settle();
    assert!(!menu_open(&mut h));
}

#[gpui::test]
fn completion_context_distinguishes_trigger_char_word_and_incomplete(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({
      value: "",
      lsp: {
        completion_triggers: ["."],
        completion: ({ context }, cx) => {
          this.log.push(context.triggerKind + ":" + (context.triggerCharacter ?? "none"));
          cx.notify();
          return { isIncomplete: true, items: [{ label: "foo" }] };
        },
      },
    });
  }
"#,
    );
    h.focus();
    h.context.simulate_input("f");
    h.settle();
    h.context.simulate_input("o");
    h.settle();
    h.context.simulate_input(".");
    h.settle();
    assert_eq!(h.log(), "1:none,3:none,2:.");
}

#[gpui::test]
fn tab_replace_after_typing_and_post_caret_additional_edits_undo_as_one(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    const at = (line, a, b) => ({ start: { line, character: a }, end: { line, character: b } });
    this.code = EditorState.new({
      value: "fxyz\ntail",
      lsp: {
        completion: () => ({
          isIncomplete: false,
          items: [{
            label: "focus",
            textEdit: { newText: "focus", insert: at(0, 0, 1), replace: at(0, 0, 4) },
            additionalTextEdits: [{ range: at(1, 0, 4), newText: "TAIL" }],
          }],
        }),
      },
    });
  }
"#,
    );
    let editor = h.editor.clone();
    h.focus();
    h.context
        .update(|_, cx| editor.update(cx, |state, cx| state.set_selected_range(1..1, cx)));
    h.context
        .update(|window, cx| editor.update(cx, |state, cx| state.show_completions(window, cx)));
    h.settle();
    assert!(menu_open(&mut h));
    h.context.simulate_input("o");
    h.settle();
    assert_eq!(h.text(), "foxyz\ntail");
    h.context.simulate_keystrokes("tab");
    h.settle();
    assert_eq!(
        h.text(),
        "focus\nTAIL",
        "replace covered the shifted suffix and post-caret additionalTextEdits applied cleanly"
    );
    assert_eq!(h.cursor(), "focus".len());

    h.context.simulate_keystrokes("ctrl-z");
    h.settle();
    assert_eq!(
        h.text(),
        "foxyz\ntail",
        "completion and additionalTextEdits undo in one step"
    );
}

#[gpui::test]
fn apply_edits_order_independent_preserves_selection_and_redo(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    const at = (line, a, b) => ({ start: { line, character: a }, end: { line, character: b } });
    this.code = EditorState.new({ value: "hello\nworld" });
    this.code.on("change", (_, cx) => {
      const sel = this.code.selection();
      this.log.push(sel ? `${sel.start.line}:${sel.start.character}-${sel.end.line}:${sel.end.character}` : "none");
      cx.notify();
    });
    this.code.set_selection(at(1, 1, 4));
    // Non-empty replace followed by insert at same start: valid in LSP regardless of order.
    this.code.apply_edits([
      { range: at(0, 0, 5), newText: "B" },
      { range: at(0, 0, 0), newText: "A" },
    ]);
  }
"#,
    );
    assert_eq!(h.text(), "AB\nworld");
    assert_eq!(
        h.log(),
        "1:1-1:4",
        "on(change) observes the preserved selection"
    );
    h.focus();
    h.context.simulate_keystrokes("ctrl-z");
    h.settle();
    assert_eq!(h.text(), "hello\nworld");
    h.context.simulate_keystrokes("ctrl-y");
    h.settle();
    assert_eq!(h.text(), "AB\nworld");
    let editor = h.editor.clone();
    let sel = h.context.update(|_, cx| editor.read(cx).selected_range());
    assert_eq!(sel, 4..7, "redo restores the preserved selection on `orl`");
}

#[gpui::test]
fn code_actions_preserve_numeric_code_and_work_without_prior_focus(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    const at = (a, b) => ({ start: { line: 0, character: a }, end: { line: 0, character: b } });
    this.code = EditorState.new({
      value: "let x = 1",
      lsp: {
        code_actions: ({ context }, cx) => {
          const d = context.diagnostics[0];
          this.log.push((typeof d.code) + ":" + d.code);
          cx.notify();
          return [{ title: "Fix" }];
        },
        perform_code_action: () => {},
      },
    });
    this.code.set_diagnostics([{ range: at(4, 5), severity: 1, code: 2304, message: "err" }]);
    this.code.set_cursor({ line: 0, character: 4 });
    this.code.show_code_actions();
  }
"#,
    );
    assert_eq!(h.log(), "number:2304");
    let editor = h.editor.clone();
    let open = h
        .context
        .update(|_, cx| editor.read(cx).code_action_menu_state().open);
    assert!(open, "show_code_actions focuses and opens even from unfocused state");
}

#[gpui::test]
fn show_document_error_or_stale_edit_does_not_jump_and_unfocused_go_to_definition_works(
    cx: &mut TestAppContext,
) {
    // Handler throws: must not jump to a foreign line in the current file.
    let mut throwing = open(
        cx,
        &definition_source(
            r#"show_document: async () => { throw new Error("cannot open"); },"#,
        ),
    );
    let editor = throwing.editor.clone();
    // Intentionally NOT calling throwing.focus() first!
    throwing
        .context
        .update(|_, cx| editor.update(cx, |state, cx| state.set_selected_range(1..1, cx)));
    throwing.context.update(|window, cx| {
        editor.update(cx, |state, cx| state.go_to_definition_at_cursor(window, cx))
    });
    throwing.settle();
    assert_eq!(
        throwing.cursor(),
        1,
        "a failing show_document handler must not jump inside the current buffer"
    );

    // Document changes while awaiting show_document: must not apply stale jump.
    let mut stale = open(
        cx,
        &definition_source(
            r#"show_document: async () => { this.code.set_value("replaced\ntwo\nthree"); return false; },"#,
        ),
    );
    go_to_definition(&mut stale);
    assert_eq!(
        stale.cursor(),
        0,
        "set_value bumped revision so stale fallback jump is skipped"
    );
}

#[gpui::test]
fn cursor_event_fires_when_equal_byte_edit_changes_line_and_column(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({ value: "abc\ndef" });
    this.code.set_cursor({ line: 1, character: 0 });
    this.code.on("cursor", ({ position }, cx) => {
      this.log.push(position.line + ":" + position.character);
      cx.notify();
    });
  }
"#,
    );
    let editor = h.editor.clone();
    // Replaces 4 bytes ("abc\n") with 4 bytes ("wxyz"): byte offset stays 4, position becomes 0:4.
    h.context.update(|window, cx| {
        editor.update(cx, |state, cx| {
            state
                .apply_lsp_edits(
                    &[lsp_types::TextEdit::new(
                        lsp_types::Range::new(
                            lsp_types::Position::new(0, 0),
                            lsp_types::Position::new(1, 0),
                        ),
                        "wxyz".into(),
                    )],
                    window,
                    cx,
                )
                .expect("disjoint edit");
        });
    });
    assert_eq!(h.text(), "wxyzdef");
    assert_eq!(h.log(), "0:4");
}

#[gpui::test]
fn invalid_lsp_options_reject_without_leaking_editor_entities(cx: &mut TestAppContext) {
    cx.update(crate::init);
    for (lsp, wanted) in [
        ("42", "lsp must be an object"),
        ("{ hover: 123 }", "lsp.hover must be a function"),
        ("{ completion_triggers: '.' }", "completion_triggers"),
    ] {
        let runtime = ShellRuntime::new_isolated().expect("runtime");
        cx.update(|cx| runtime.set_global(cx));
        let source = format!(
            r#"
import {{ View }} from "gpui-kit";
import {{ EditorState }} from "gpui-base";
export default class Code extends View {{
  init() {{ this.code = EditorState.new({{ lsp: {lsp} }}); }}
  render() {{ return "x"; }}
}}
"#
        );
        let view_type = runtime.load_source("code", &source).expect("load");
        let window = cx.add_empty_window();
        let failure = window
            .update(|window, cx| runtime.instantiate(&view_type, window, cx))
            .err()
            .expect("init threw");
        assert!(failure.to_string().contains(wanted), "{failure}");
        assert!(
            runtime.entities().first_editor().is_none(),
            "failed EditorState.new must not leak an editor entity"
        );
    }
}

#[gpui::test]
fn a_key_handler_takes_keys_before_the_editor_bindings(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({ value: "ab" });
    this.code.on("key", (event, cx) => {
      this.log.push(event.keystroke);
      cx.notify();
      if (event.key === "backspace") {
        this.code.apply_edits([{ range: { start: { line: 0, character: 0 }, end: { line: 0, character: 0 } }, newText: "<" }]);
        return true;
      }
      return false;
    });
  }
"#,
    );
    let editor = h.editor.clone();
    h.focus();
    h.context
        .update(|_, cx| editor.update(cx, |state, cx| state.set_selected_range(2..2, cx)));
    h.settle();
    h.context.simulate_keystrokes("backspace");
    h.settle();
    assert_eq!(h.text(), "<ab", "the handler replaced backspace; the editor deleted nothing");
    h.context.simulate_keystrokes("c");
    h.settle();
    assert_eq!(h.text(), "<abc", "a key the handler passes on still types");
    assert_eq!(h.log(), "backspace,c");
}

#[gpui::test]
fn a_key_handler_hears_nothing_while_the_editor_is_unfocused(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({ value: "" });
    this.code.on("key", (event, cx) => { this.log.push(event.key); cx.notify(); return true; });
  }
"#,
    );
    h.context.simulate_keystrokes("x");
    assert_eq!(h.log(), "");
}

#[gpui::test]
fn semantic_tokens_follow_edits_until_the_next_set(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({ value: "val x\nval y" });
    const at = (line, a, b) => ({ start: { line, character: a }, end: { line, character: b } });
    this.code.set_semantic_tokens([{ range: at(0, 0, 3), type: "keyword" }, { range: at(1, 0, 3), type: "keyword" }]);
  }
"#,
    );
    let editor = h.editor.clone();
    h.focus();
    h.context
        .update(|_, cx| editor.update(cx, |state, cx| state.set_selected_range(0..0, cx)));
    h.context.simulate_keystrokes("enter");
    h.settle();
    let starts = h.context.update(|_, cx| {
        let state = editor.read(cx);
        state
            .lsp()
            .pushed_semantic_token_ranges()
            .map(|range| state.text().offset_to_position(range.start).line)
            .collect::<Vec<_>>()
    });
    assert_eq!(starts, [1, 2], "a new line above moved both keywords down");
}

#[gpui::test]
fn a_key_handler_knows_when_a_menu_is_open(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({ value: "x", lsp: { completion: () => [{ label: "xylophone" }] } });
    this.code.on("key", (event, cx) => { this.log.push(`${event.key}:${event.menu}`); cx.notify(); return false; });
  }
"#,
    );
    let editor = h.editor.clone();
    h.focus();
    h.context
        .update(|_, cx| editor.update(cx, |state, cx| state.set_selected_range(1..1, cx)));
    h.context.simulate_keystrokes("right");
    h.context
        .update(|window, cx| editor.update(cx, |state, cx| state.show_completions(window, cx)));
    h.settle();
    h.context.simulate_keystrokes("enter");
    h.settle();
    assert_eq!(h.log(), "right:false,enter:true");
    assert_eq!(h.text(), "xylophone", "the menu still got enter");
}

#[gpui::test]
fn a_key_handler_can_move_redo_to_another_key(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({ value: "" });
    this.code.on("key", (event) => {
      if (event.keystroke === "ctrl-shift-z") { this.code.redo(); return true; }
      if (event.keystroke === "ctrl-y") return true;
      return false;
    });
  }
"#,
    );
    h.focus();
    h.context.simulate_keystrokes("a");
    h.settle();
    h.context.simulate_keystrokes("ctrl-z");
    h.settle();
    assert_eq!(h.text(), "");
    h.context.simulate_keystrokes("ctrl-y");
    h.settle();
    assert_eq!(h.text(), "", "ctrl-y no longer redoes");
    h.context.simulate_keystrokes("ctrl-shift-z");
    h.settle();
    assert_eq!(h.text(), "a");
}

#[gpui::test]
fn a_script_folds_imports_from_inside_their_first_line(cx: &mut TestAppContext) {
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({ value: "package a\n\nimport b.C\nimport d.E\n\nfun f() {}" });
    this.code.set_folds([{ start: { line: 2, character: 7 }, end_line: 3 }]);
    this.code.set_folded(2);
    this.log.push(JSON.stringify(this.code.folded()));
  }
"#,
    );
    h.settle();
    let editor = h.editor.clone();
    let (folded, hidden, head) = h.context.update(|_, cx| {
        let state = editor.read(cx);
        let map = state.display_map();
        (
            map.folded_ranges().to_vec(),
            map.is_buffer_line_hidden(3),
            map.is_buffer_line_hidden(4),
        )
    });
    assert_eq!(folded, [gpui_base::input::FoldRange::with_head(2, 4, 7)]);
    assert!(hidden, "the last import is hidden");
    assert!(!head, "the line after the imports ends the fold and stays");
    assert_eq!(h.log(), "[2]");
}

#[gpui::test]
fn hover_waits_on_a_glyph_and_stays_while_the_pointer_heads_for_the_card(cx: &mut TestAppContext) {
    use gpui::{Modifiers, point, px};
    use std::time::Duration;

    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({
      value: "alpha beta\nx",
      lsp: {
        hover: async ({ position }, cx) => {
          this.log.push(position.line + ":" + position.character);
          cx.notify();
          return { contents: { kind: "markdown", value: "**doc** wide enough to reach past both words" } };
        },
      },
    });
  }
"#,
    );
    let editor = h.editor.clone();
    let center = |h: &mut Harness, offset: usize| {
        h.context.update(|_, cx| {
            editor
                .read(cx)
                .range_to_bounds(&(offset..offset + 1))
                .expect("laid out")
                .center()
        })
    };
    let popover = |h: &mut Harness| h.context.update(|_, cx| editor.read(cx).hover_popover().is_some());
    let mut rest = |h: &mut Harness, ms: u64| {
        h.context.executor().advance_clock(Duration::from_millis(ms));
        h.settle();
    };
    let alpha = center(&mut h, 2);
    let line_end = point(alpha.x + px(400.), alpha.y);

    h.context.simulate_mouse_move(line_end, None, Modifiers::default());
    rest(&mut h, 600);
    assert!(!popover(&mut h), "past the line's end there is no symbol to describe");

    h.context.simulate_mouse_move(alpha, None, Modifiers::default());
    rest(&mut h, 400);
    assert!(!popover(&mut h), "Studio waits 500 ms");
    rest(&mut h, 200);
    assert!(popover(&mut h));

    // The card is below line 0; heading down-right for it, the pointer crosses `beta`.
    let b = center(&mut h, 6);
    h.context.simulate_mouse_move(point(b.x, alpha.y + px(4.)), None, Modifiers::default());
    rest(&mut h, 600);
    assert!(popover(&mut h), "heading for the card keeps it open");
    assert_eq!(h.log(), "0:2", "and asks about nothing on the way");

    let beta = center(&mut h, 7);
    h.context.simulate_mouse_move(point(beta.x, alpha.y - px(4.)), None, Modifiers::default());
    h.settle();
    assert!(!popover(&mut h), "another symbol closes the card at once");
    rest(&mut h, 600);
    assert!(popover(&mut h));
    assert_eq!(h.log(), "0:2,0:7");
}

#[gpui::test]
fn click_implementation_marker(cx: &mut TestAppContext) {
    use gpui::{Modifiers, point, px};
    let mut h = open(cx, r#"
  init() {
    this.log = [];
    this.code = EditorState.new({
      value: "alpha\nbeta",
      lsp: { implementation: ({line, x, y}, cx) => {
        const caret = this.code.cursor_anchor();
        this.log.push([line, x > 12, y > caret.y].join(":"));
        cx.notify();
      } },
    });
    this.code.set_implementation_lines([1], [1]);
  }
"#);
    let editor = h.editor.clone();
    for offset in [0, 6] {
        let y = h.context.update(|_, cx| editor.read(cx).range_to_bounds(&(offset..offset + 1)).unwrap().center().y);
        h.context.simulate_click(point(px(40.), y), Modifiers::default());
        h.settle();
    }
    assert_eq!(h.log(), "1:true:true");
}

#[gpui::test]
fn reveal_readonly_navigation_before_layout(cx: &mut TestAppContext) {
    use gpui::{Focusable, px};
    let mut h = open(
        cx,
        r#"
  init() {
    this.log = [];
    this.code = EditorState.new({ value: "val x = 1\n".repeat(100), readonly: true });
    this.code.set_cursor({ line: 25, character: 4 });
    this.code.on("key", () => {
      this.code.set_cursor({ line: 26, character: 4 });
      this.code.reveal_cursor(-10);
      return true;
    });
    this.code.reveal_cursor();
  }
"#,
    );
    h.settle();
    let editor = h.editor.clone();
    h.context.update(|window, cx| {
        let state = editor.read(cx);
        assert!(state.focus_handle(cx).is_focused(window));
        assert_eq!(state.cursor(), 254);
        let caret = state.range_to_bounds(&(254..254)).unwrap();
        assert!((caret.center().y - state.input_bounds().center().y).abs() < px(2.));
    });
    // Jump one row down within the same viewport.
    h.context.simulate_keystrokes("ctrl-b");
    h.settle();
    h.context.update(|_, cx| {
        let state = editor.read(cx);
        assert_eq!(state.cursor(), 264);
        let caret = state.range_to_bounds(&(264..264)).unwrap();
        assert!((caret.center().y - state.input_bounds().center().y + px(10.)).abs() < px(2.));
    });
}

#[gpui::test]
fn ctrl_click_follows_definition_without_hover(cx: &mut TestAppContext) {
    use gpui::Modifiers;
    let mut h = open(
        cx,
        &definition_source(
            r#"show_document: (params, cx) => { this.log.push(params.uri); cx.notify(); return true; },"#,
        ),
    );
    let editor = h.editor.clone();
    let target = h.context.update(|_, cx| {
        editor.read(cx).range_to_bounds(&(5..6)).unwrap().center()
    });
    h.context.simulate_click(target, Modifiers {
        control: true,
        platform: cfg!(target_os = "macos"),
        ..Default::default()
    });
    h.settle();
    assert_eq!(h.log(), "file:///other.kt");
}
