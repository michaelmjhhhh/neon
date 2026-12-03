//! Vim keys in the editor, after Zed's vim mode (`crates/vim` and
//! `assets/keymaps/vim.json` in zed-industries/zed): a Normal mode where
//! keys move and edit, with the `d`, `c` and `y` operators, and an Insert
//! mode that types as usual. There is no Visual mode, `.` or `:`.
//!
//! As in Zed, the keys are ordinary key bindings, picked by the editor
//! pane's key context: `vim_mode` is `normal`, `operator` while an operator
//! waits for its motion, or `insert`; `VimControl` marks the modes where
//! motions work, and `VimCount` a count being typed. See [`bindings`].
//! The pane runs each action with [`motion`] and [`normal`], which read
//! the text alone.

pub(crate) mod motion;
pub(crate) mod normal;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::{
    App, ClipboardEntry, ClipboardItem, FontWeight, IntoElement, KeyBinding, Keystroke,
    ParentElement as _, SharedString, Styled as _, div, prelude::FluentBuilder as _, px,
};
use serde::{Deserialize, Serialize};

use motion::Goal;

gpui_kit::actions!(
    vim,
    [
        Left,
        Right,
        WrappingLeft,
        WrappingRight,
        Down,
        Up,
        StartOfLine,
        FirstNonWhitespace,
        EndOfLine,
        StartOfDocument,
        EndOfDocument,
        NextLineStart,
        PreviousLineStart,
        CurrentLine,
        InsertBefore,
        InsertAfter,
        InsertFirstNonWhitespace,
        InsertEndOfLine,
        InsertLineBelow,
        InsertLineAbove,
        DeleteLeft,
        DeleteRight,
        DeleteToEndOfLine,
        ChangeToEndOfLine,
        Substitute,
        SubstituteLine,
        YankLine,
        PushDelete,
        PushChange,
        PushYank,
        Undo,
        Redo,
        NormalBefore,
        ClearOperators,
        Tab,
    ]
);

/// `gj` and `gk`: down or up a row on screen, through wrapped lines.
#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = vim, no_json)]
pub(crate) struct DisplayDown;

#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = vim, no_json)]
pub(crate) struct DisplayUp;

#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = vim, no_json)]
pub(crate) struct NextWordStart {
    pub(crate) ignore_punctuation: bool,
}

#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = vim, no_json)]
pub(crate) struct NextWordEnd {
    pub(crate) ignore_punctuation: bool,
}

#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = vim, no_json)]
pub(crate) struct PreviousWordStart {
    pub(crate) ignore_punctuation: bool,
}

#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = vim, no_json)]
pub(crate) struct Paste {
    pub(crate) before: bool,
}

/// A digit of a count, such as the 5 of `5j`.
#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = vim, no_json)]
pub(crate) struct Number(pub(crate) usize);

/// Motions and counts: Normal mode, and an operator waiting for a motion.
/// Each context matches at the editor's own depth, so bound after GPUI
/// Kit's keys, these win over the editor's Enter, Backspace and arrows.
const CONTROL: &str = "VimControl > Input";
const COUNT: &str = "(VimControl && VimCount) > Input";
const NORMAL: &str = "vim_mode == normal > Input";
const OPERATOR: &str = "vim_mode == operator > Input";
const INSERT: &str = "vim_mode == insert > Input";

/// The keys, as Zed's `vim.json` binds them.
pub(crate) fn bindings() -> Vec<KeyBinding> {
    let control = Some(CONTROL);
    let normal = Some(NORMAL);
    let operator = Some(OPERATOR);
    let insert = Some(INSERT);
    let word = |ignore_punctuation| NextWordStart { ignore_punctuation };
    let word_end = |ignore_punctuation| NextWordEnd { ignore_punctuation };
    let word_back = |ignore_punctuation| PreviousWordStart { ignore_punctuation };
    let mut bindings = vec![
        // Motions.
        KeyBinding::new("h", Left, control),
        KeyBinding::new("left", Left, control),
        KeyBinding::new("backspace", WrappingLeft, control),
        KeyBinding::new("l", Right, control),
        KeyBinding::new("right", Right, control),
        KeyBinding::new("space", WrappingRight, control),
        KeyBinding::new("j", Down, control),
        KeyBinding::new("down", Down, control),
        KeyBinding::new("k", Up, control),
        KeyBinding::new("up", Up, control),
        KeyBinding::new("g j", DisplayDown, control),
        KeyBinding::new("g down", DisplayDown, control),
        KeyBinding::new("g k", DisplayUp, control),
        KeyBinding::new("g up", DisplayUp, control),
        KeyBinding::new("w", word(false), control),
        KeyBinding::new("shift-w", word(true), control),
        KeyBinding::new("e", word_end(false), control),
        KeyBinding::new("shift-e", word_end(true), control),
        KeyBinding::new("b", word_back(false), control),
        KeyBinding::new("shift-b", word_back(true), control),
        KeyBinding::new("0", StartOfLine, control),
        KeyBinding::new("home", StartOfLine, control),
        KeyBinding::new("^", FirstNonWhitespace, control),
        KeyBinding::new("$", EndOfLine, control),
        KeyBinding::new("end", EndOfLine, control),
        KeyBinding::new("g g", StartOfDocument, control),
        KeyBinding::new("shift-g", EndOfDocument, control),
        KeyBinding::new("enter", NextLineStart, control),
        KeyBinding::new("+", NextLineStart, control),
        KeyBinding::new("-", PreviousLineStart, control),
        // Normal mode types nothing; the editor would indent.
        KeyBinding::new("tab", Tab, control),
        KeyBinding::new("shift-tab", Tab, control),
        // Commands.
        KeyBinding::new("i", InsertBefore, normal),
        KeyBinding::new("a", InsertAfter, normal),
        KeyBinding::new("shift-i", InsertFirstNonWhitespace, normal),
        KeyBinding::new("shift-a", InsertEndOfLine, normal),
        KeyBinding::new("o", InsertLineBelow, normal),
        KeyBinding::new("shift-o", InsertLineAbove, normal),
        KeyBinding::new("d", PushDelete, normal),
        KeyBinding::new("c", PushChange, normal),
        KeyBinding::new("y", PushYank, normal),
        KeyBinding::new("x", DeleteRight, normal),
        KeyBinding::new("delete", DeleteRight, normal),
        KeyBinding::new("shift-x", DeleteLeft, normal),
        KeyBinding::new("shift-d", DeleteToEndOfLine, normal),
        KeyBinding::new("shift-c", ChangeToEndOfLine, normal),
        KeyBinding::new("s", Substitute, normal),
        KeyBinding::new("shift-s", SubstituteLine, normal),
        KeyBinding::new("shift-y", YankLine, normal),
        KeyBinding::new("p", Paste { before: false }, normal),
        KeyBinding::new("shift-p", Paste { before: true }, normal),
        KeyBinding::new("u", Undo, normal),
        KeyBinding::new("ctrl-r", Redo, normal),
        // An operator's own key again takes the current line: `dd`.
        KeyBinding::new("d", CurrentLine, Some("vim_operator == d > Input")),
        KeyBinding::new("c", CurrentLine, Some("vim_operator == c > Input")),
        KeyBinding::new("y", CurrentLine, Some("vim_operator == y > Input")),
        KeyBinding::new("escape", ClearOperators, operator),
        KeyBinding::new("ctrl-c", ClearOperators, operator),
        KeyBinding::new("ctrl-[", ClearOperators, operator),
        KeyBinding::new("escape", NormalBefore, insert),
        KeyBinding::new("ctrl-c", NormalBefore, insert),
        KeyBinding::new("ctrl-[", NormalBefore, insert),
    ];
    bindings.extend((1..=9).map(|n| KeyBinding::new(&n.to_string(), Number(n), control)));
    // After `0` as a motion, so it wins while a count is being typed.
    bindings.push(KeyBinding::new("0", Number(0), Some(COUNT)));
    bindings
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Normal,
    Insert,
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Mode::Normal => "NORMAL",
            Mode::Insert => "INSERT",
        }
    }
}

/// A command waiting for a motion to say which text it acts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operator {
    Delete,
    Change,
    Yank,
}

impl Operator {
    fn id(self) -> &'static str {
        match self {
            Operator::Delete => "d",
            Operator::Change => "c",
            Operator::Yank => "y",
        }
    }
}

/// An editor pane's Vim state while Vim keys are on.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Vim {
    pub(crate) mode: Mode,
    pub(crate) operator: Option<Operator>,
    /// The count before an operator, as the 2 of `2dw`, or before a motion.
    pre_count: Option<usize>,
    /// The count after an operator, as the 3 of `d3w`.
    post_count: Option<usize>,
    /// Where the last move up or down aimed, and the caret it left, so the
    /// next one keeps aiming there unless the caret moved since.
    goal: Option<(usize, Goal)>,
}

/// The largest count a command takes, so a mistyped `99999j` cannot stall
/// the window.
const MAX_COUNT: usize = 9999;

impl Vim {
    pub(crate) fn new() -> Self {
        Self {
            mode: Mode::Normal,
            operator: None,
            pre_count: None,
            post_count: None,
            goal: None,
        }
    }

    /// The pane's key context, which decides which bindings are live.
    pub(crate) fn key_context(&self) -> String {
        let mut context = String::from("Vim");
        match (self.mode, self.operator) {
            (Mode::Insert, _) => context.push_str(" vim_mode=insert"),
            (Mode::Normal, None) => context.push_str(" VimControl vim_mode=normal"),
            (Mode::Normal, Some(operator)) => {
                context.push_str(" VimControl vim_mode=operator vim_operator=");
                context.push_str(operator.id());
            }
        }
        let counting = match self.operator {
            None => self.pre_count.is_some(),
            Some(_) => self.post_count.is_some(),
        };
        if counting {
            context.push_str(" VimCount");
        }
        context
    }

    pub(crate) fn push_digit(&mut self, digit: usize) {
        let count = match self.operator {
            None => &mut self.pre_count,
            Some(_) => &mut self.post_count,
        };
        *count = Some((count.unwrap_or(0).saturating_mul(10) + digit).min(MAX_COUNT));
    }

    /// The count for the next command, both counts multiplied, as `2d3w`
    /// deletes six words; `None` when none was typed. Clears them.
    pub(crate) fn take_count(&mut self) -> Option<usize> {
        let (pre, post) = (self.pre_count.take(), self.post_count.take());
        if pre.is_none() && post.is_none() {
            return None;
        }
        Some((pre.unwrap_or(1) * post.unwrap_or(1)).min(MAX_COUNT))
    }

    pub(crate) fn push_operator(&mut self, operator: Operator) {
        self.operator = Some(operator);
        self.goal = None;
    }

    /// Drop a waiting operator and counts. Returns whether there were any.
    pub(crate) fn clear_operators(&mut self) -> bool {
        let had = self.operator.is_some() || self.pre_count.is_some() || self.post_count.is_some();
        self.operator = None;
        self.pre_count = None;
        self.post_count = None;
        had
    }

    /// The goal of the last move up or down, if the caret is where it left it.
    pub(crate) fn goal_at(&self, caret: usize) -> Option<Goal> {
        self.goal
            .filter(|(offset, _)| *offset == caret)
            .map(|(_, goal)| goal)
    }

    pub(crate) fn set_goal(&mut self, caret: usize, goal: Option<Goal>) {
        self.goal = goal.map(|goal| (caret, goal));
    }

    /// The keys typed toward a command so far, as Zed's mode indicator
    /// shows them: counts and the waiting operator, as `2d3`.
    pub(crate) fn status(&self) -> String {
        let mut status = String::new();
        if let Some(count) = self.pre_count {
            status.push_str(&count.to_string());
        }
        if let Some(operator) = self.operator {
            status.push_str(operator.id());
        }
        if let Some(count) = self.post_count {
            status.push_str(&count.to_string());
        }
        status
    }
}

/// How keys waiting for the rest of a binding show, such as the `g` of
/// `gg`.
pub(crate) fn keystrokes_text(keystrokes: &[Keystroke]) -> String {
    keystrokes
        .iter()
        .map(|keystroke| {
            keystroke
                .key_char
                .clone()
                .unwrap_or_else(|| keystroke.key.clone())
        })
        .collect()
}

/// The mode indicator, as Zed's: the mode in a colored pill, NORMAL in the
/// accent color and INSERT in green, and the keys typed toward a command.
/// Here the pill comes first, as it sits at the status bar's left edge, so
/// it stays put while keys are typed.
pub(crate) fn mode_indicator(mode: Mode, pending: SharedString, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let (bg, fg) = match mode {
        Mode::Normal => (theme.primary, theme.primary_foreground),
        Mode::Insert => (theme.success, theme.success_foreground),
    };
    div()
        .flex()
        .flex_none()
        .items_center()
        .gap_2()
        .child(
            div()
                .px_1p5()
                .rounded(px(4.))
                .bg(bg)
                .text_color(fg)
                .text_xs()
                .font_weight(FontWeight::BOLD)
                .line_height(px(18.))
                .child(mode.label()),
        )
        .when_some((!pending.is_empty()).then_some(pending), |this, pending| {
            this.child(div().text_color(theme.foreground).child(pending))
        })
}

/// What the clipboard entry says about its text, as Zed's
/// `ClipboardSelection` does: whole lines paste as lines.
#[derive(Serialize, Deserialize)]
struct ClipboardMetadata {
    is_entire_line: bool,
}

/// Put `text` on the clipboard, as Zed does with `use_system_clipboard`
/// set to `always`, its default: every yank, delete and change.
pub(crate) fn write_register(text: String, linewise: bool, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string_with_json_metadata(
        text,
        ClipboardMetadata {
            is_entire_line: linewise,
        },
    ));
}

/// The clipboard's text, and whether it is whole lines from `yy` or `dd`.
pub(crate) fn read_register(cx: &App) -> Option<(String, bool)> {
    let item = cx.read_from_clipboard()?;
    let text = item.text()?;
    let linewise = item.entries().iter().any(|entry| match entry {
        ClipboardEntry::String(string) => string
            .metadata_json::<ClipboardMetadata>()
            .is_some_and(|metadata| metadata.is_entire_line),
        _ => false,
    });
    Some((text, linewise))
}

#[cfg(test)]
pub(crate) mod test {
    use gpui_kit::component::input::Rope;
    use gpui_kit::{KeyBindingContextPredicate, KeyContext};

    use super::*;

    /// The text with `|` taken out, and the offset it marked.
    pub(crate) fn at(marked: &str) -> (Rope, usize) {
        let offset = marked.find('|').expect("a caret");
        (Rope::from(marked.replacen('|', "", 1).as_str()), offset)
    }

    /// The text with `|` at `offset`.
    pub(crate) fn mark(text: &Rope, offset: usize) -> String {
        let mut text = text.to_string();
        text.insert(offset, '|');
        text
    }

    fn depth(predicate: &str, context: &str) -> Option<usize> {
        let predicate = KeyBindingContextPredicate::parse(predicate).unwrap();
        let stack: Vec<KeyContext> = ["Workspace", context, "Input"]
            .iter()
            .map(|name| KeyContext::parse(name).unwrap())
            .collect();
        predicate.depth_of(&stack)
    }

    #[test]
    fn bindings_follow_the_mode() {
        let mut vim = Vim::new();
        let normal = vim.key_context();
        // At the editor's depth, so they outrank its own Enter and Tab.
        assert_eq!(depth(CONTROL, &normal), Some(3));
        assert_eq!(depth(NORMAL, &normal), Some(3));
        assert_eq!(depth(OPERATOR, &normal), None);
        assert_eq!(depth(COUNT, &normal), None);

        vim.push_operator(Operator::Delete);
        let operator = vim.key_context();
        assert_eq!(depth(CONTROL, &operator), Some(3));
        assert_eq!(depth(NORMAL, &operator), None);
        assert_eq!(depth(OPERATOR, &operator), Some(3));
        assert_eq!(depth("vim_operator == d > Input", &operator), Some(3));
        assert_eq!(depth("vim_operator == y > Input", &operator), None);

        vim.push_digit(3);
        assert_eq!(depth(COUNT, &vim.key_context()), Some(3));

        vim.clear_operators();
        vim.mode = Mode::Insert;
        let insert = vim.key_context();
        assert_eq!(depth(CONTROL, &insert), None);
        assert_eq!(depth(INSERT, &insert), Some(3));
        // The find bar's field is not the editor.
        assert_eq!(depth(INSERT, "Workspace"), None);
    }

    #[test]
    fn counts_multiply_around_an_operator() {
        let mut vim = Vim::new();
        assert_eq!(vim.take_count(), None);
        vim.push_digit(1);
        vim.push_digit(0);
        assert_eq!(vim.status(), "10");
        assert_eq!(vim.take_count(), Some(10));
        vim.push_digit(2);
        vim.push_operator(Operator::Delete);
        vim.push_digit(3);
        assert_eq!(vim.status(), "2d3");
        assert_eq!(vim.take_count(), Some(6));
        for _ in 0..8 {
            vim.push_digit(9);
        }
        assert_eq!(vim.take_count(), Some(MAX_COUNT));
    }

    #[test]
    fn the_goal_holds_while_the_caret_stays() {
        let mut vim = Vim::new();
        vim.set_goal(7, Some(Goal::Column(3)));
        assert_eq!(vim.goal_at(7), Some(Goal::Column(3)));
        assert_eq!(vim.goal_at(8), None);
    }
}
