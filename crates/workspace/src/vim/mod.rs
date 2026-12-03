//! Vim keys in the editor, after Zed's vim mode (`crates/vim` and
//! `assets/keymaps/vim.json` in zed-industries/zed): a Normal mode where
//! keys move and edit, with operators such as `d`, `c` and `y`, text
//! objects such as `iw`, Visual and Visual Line modes that select, and an
//! Insert mode that types as usual. `.` repeats the last change. There is
//! no Visual Block mode, `:`, register or macro.
//!
//! As in Zed, the keys are ordinary key bindings, picked by the editor
//! pane's key context: `vim_mode` is `normal`, `operator` while an operator
//! waits for its motion, `waiting` while a key such as `f` waits for a
//! character, `visual` or `insert`; `VimControl` marks the modes where
//! motions work, and `VimCount` a count being typed. See [`bindings`].
//! The pane runs each action with [`motion`], [`object`] and [`normal`],
//! which read the text alone.

pub(crate) mod markdown;
pub(crate) mod motion;
pub(crate) mod normal;
pub(crate) mod object;
pub(crate) mod repeat;
pub(crate) mod search;

use gpui_kit::component::ActiveTheme as _;
use gpui_kit::component::input::{DeleteToBeginningOfLine, DeleteToPreviousWordStart, Rope};
use gpui_kit::{
    App, ClipboardItem, FontWeight, IntoElement, KeyBinding, KeyContext, Keystroke,
    ParentElement as _, SharedString, Styled as _, div, prelude::FluentBuilder as _, px,
};

use motion::{Goal, Motion};
use repeat::Change;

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
        RepeatFind,
        RepeatFindReversed,
        Matching,
        GoToPercentage,
        StartOfParagraph,
        EndOfParagraph,
        SentenceBackward,
        SentenceForward,
        PreviousHeading,
        NextHeading,
        WindowTop,
        WindowMiddle,
        WindowBottom,
        ScrollDown,
        ScrollUp,
        PageDown,
        PageUp,
        ScrollCursorTop,
        ScrollCursorCenter,
        ScrollCursorBottom,
        MoveToNextMatch,
        MoveToPreviousMatch,
        MoveToNext,
        MoveToPrevious,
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
        JoinLines,
        JoinLinesNoWhitespace,
        ChangeCase,
        PushDelete,
        PushChange,
        PushYank,
        PushIndent,
        PushOutdent,
        PushLowercase,
        PushUppercase,
        PushOppositeCase,
        PushReplace,
        Undo,
        Redo,
        Repeat,
        NormalBefore,
        ClearOperators,
        ReplaceWithNewline,
        Tab,
        InsertIndent,
        InsertOutdent,
        ToggleVisual,
        ToggleVisualLine,
        RestoreVisualSelection,
        SwitchToNormalMode,
        OtherEnd,
        VisualDelete,
        VisualDeleteLine,
        VisualYank,
        VisualYankLine,
        VisualChange,
        VisualChangeLine,
        VisualIndent,
        VisualOutdent,
        ConvertToLowerCase,
        ConvertToUpperCase,
        VisualToggleCase,
        VisualJoinLines,
        VisualJoinLinesNoWhitespace,
        Sentence,
        Paragraph,
        Quotes,
        DoubleQuotes,
        BackQuotes,
        Parentheses,
        SquareBrackets,
        CurlyBrackets,
        AngleBrackets,
        EntireFile,
        Section,
        ListItem,
        CodeBlock,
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

/// `f` and `t`, which wait for the character to find.
#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = vim, no_json)]
pub(crate) struct FindForward {
    pub(crate) before: bool,
}

/// `F` and `T`.
#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = vim, no_json)]
pub(crate) struct FindBackward {
    pub(crate) after: bool,
}

/// `/` and `?`.
#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = vim, no_json)]
pub(crate) struct Search {
    pub(crate) backward: bool,
}

/// `i` and `a` after an operator or in Visual mode, which wait for the
/// object's key.
#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = vim, no_json)]
pub(crate) struct PushObject {
    pub(crate) around: bool,
}

/// The `w` and `W` of `iw` and `iW`.
#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = vim, no_json)]
pub(crate) struct Word {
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

/// Motions and counts: Normal mode, Visual mode, and an operator waiting
/// for a motion. Each context matches at the editor's own depth, so bound
/// after GPUI Kit's keys, these win over the editor's Enter, Backspace and
/// arrows.
const CONTROL: &str = "VimControl > Input";
const COUNT: &str = "(VimControl && VimCount) > Input";
const NORMAL: &str = "vim_mode == normal > Input";
const OPERATOR: &str = "vim_mode == operator > Input";
const VISUAL: &str = "vim_mode == visual > Input";
const WAITING: &str = "vim_mode == waiting > Input";
const OBJECT: &str = "(vim_operator == i || vim_operator == a) > Input";
const INSERT: &str = "vim_mode == insert > Input";

/// The keys, as Zed's `vim.json` binds them.
pub(crate) fn bindings() -> Vec<KeyBinding> {
    let control = Some(CONTROL);
    let normal = Some(NORMAL);
    let operator = Some(OPERATOR);
    let visual = Some(VISUAL);
    let waiting = Some(WAITING);
    let object = Some(OBJECT);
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
        KeyBinding::new("f", FindForward { before: false }, control),
        KeyBinding::new("t", FindForward { before: true }, control),
        KeyBinding::new("shift-f", FindBackward { after: false }, control),
        KeyBinding::new("shift-t", FindBackward { after: true }, control),
        KeyBinding::new(";", RepeatFind, control),
        KeyBinding::new(",", RepeatFindReversed, control),
        KeyBinding::new("%", Matching, control),
        KeyBinding::new("{", StartOfParagraph, control),
        KeyBinding::new("}", EndOfParagraph, control),
        KeyBinding::new("(", SentenceBackward, control),
        KeyBinding::new(")", SentenceForward, control),
        KeyBinding::new("[ [", PreviousHeading, control),
        KeyBinding::new("] ]", NextHeading, control),
        KeyBinding::new("shift-h", WindowTop, control),
        KeyBinding::new("shift-m", WindowMiddle, control),
        KeyBinding::new("shift-l", WindowBottom, control),
        KeyBinding::new("ctrl-d", ScrollDown, control),
        KeyBinding::new("ctrl-u", ScrollUp, control),
        KeyBinding::new("ctrl-f", PageDown, control),
        KeyBinding::new("pagedown", PageDown, control),
        KeyBinding::new("ctrl-b", PageUp, control),
        KeyBinding::new("pageup", PageUp, control),
        KeyBinding::new("z t", ScrollCursorTop, control),
        KeyBinding::new("z z", ScrollCursorCenter, control),
        KeyBinding::new("z b", ScrollCursorBottom, control),
        KeyBinding::new("n", MoveToNextMatch, control),
        KeyBinding::new("shift-n", MoveToPreviousMatch, control),
        KeyBinding::new("*", MoveToNext, control),
        KeyBinding::new("#", MoveToPrevious, control),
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
        KeyBinding::new(">", PushIndent, normal),
        KeyBinding::new("<", PushOutdent, normal),
        KeyBinding::new("g u", PushLowercase, normal),
        KeyBinding::new("g shift-u", PushUppercase, normal),
        KeyBinding::new("g ~", PushOppositeCase, normal),
        KeyBinding::new("x", DeleteRight, normal),
        KeyBinding::new("delete", DeleteRight, normal),
        KeyBinding::new("shift-x", DeleteLeft, normal),
        KeyBinding::new("shift-d", DeleteToEndOfLine, normal),
        KeyBinding::new("shift-c", ChangeToEndOfLine, normal),
        KeyBinding::new("s", Substitute, normal),
        KeyBinding::new("shift-s", SubstituteLine, normal),
        KeyBinding::new("shift-y", YankLine, normal),
        KeyBinding::new("shift-j", JoinLines, normal),
        KeyBinding::new("g shift-j", JoinLinesNoWhitespace, normal),
        KeyBinding::new("~", ChangeCase, normal),
        KeyBinding::new("r", PushReplace, normal),
        KeyBinding::new("p", Paste { before: false }, normal),
        KeyBinding::new("shift-p", Paste { before: true }, normal),
        KeyBinding::new("u", Undo, normal),
        KeyBinding::new("ctrl-r", Redo, normal),
        KeyBinding::new(".", Repeat, normal),
        KeyBinding::new("/", Search { backward: false }, normal),
        KeyBinding::new("?", Search { backward: true }, normal),
        KeyBinding::new("v", ToggleVisual, normal),
        KeyBinding::new("shift-v", ToggleVisualLine, normal),
        KeyBinding::new("g v", RestoreVisualSelection, normal),
        // An operator's own key again takes the current line: `dd`.
        KeyBinding::new("d", CurrentLine, Some("vim_operator == d > Input")),
        KeyBinding::new("c", CurrentLine, Some("vim_operator == c > Input")),
        KeyBinding::new("y", CurrentLine, Some("vim_operator == y > Input")),
        KeyBinding::new(">", CurrentLine, Some("vim_operator == indent > Input")),
        KeyBinding::new("<", CurrentLine, Some("vim_operator == outdent > Input")),
        KeyBinding::new("u", CurrentLine, Some("vim_operator == lowercase > Input")),
        KeyBinding::new(
            "g u",
            CurrentLine,
            Some("vim_operator == lowercase > Input"),
        ),
        KeyBinding::new(
            "shift-u",
            CurrentLine,
            Some("vim_operator == uppercase > Input"),
        ),
        KeyBinding::new(
            "g shift-u",
            CurrentLine,
            Some("vim_operator == uppercase > Input"),
        ),
        KeyBinding::new(
            "~",
            CurrentLine,
            Some("vim_operator == opposite_case > Input"),
        ),
        KeyBinding::new(
            "g ~",
            CurrentLine,
            Some("vim_operator == opposite_case > Input"),
        ),
        KeyBinding::new("i", PushObject { around: false }, operator),
        KeyBinding::new("a", PushObject { around: true }, operator),
        KeyBinding::new("escape", ClearOperators, operator),
        KeyBinding::new("ctrl-c", ClearOperators, operator),
        KeyBinding::new("ctrl-[", ClearOperators, operator),
        // Visual mode.
        KeyBinding::new("escape", SwitchToNormalMode, visual),
        KeyBinding::new("ctrl-c", SwitchToNormalMode, visual),
        KeyBinding::new("ctrl-[", SwitchToNormalMode, visual),
        KeyBinding::new("v", ToggleVisual, visual),
        KeyBinding::new("shift-v", ToggleVisualLine, visual),
        KeyBinding::new("o", OtherEnd, visual),
        KeyBinding::new("shift-o", OtherEnd, visual),
        KeyBinding::new("d", VisualDelete, visual),
        KeyBinding::new("x", VisualDelete, visual),
        KeyBinding::new("delete", VisualDelete, visual),
        KeyBinding::new("shift-d", VisualDeleteLine, visual),
        KeyBinding::new("shift-x", VisualDeleteLine, visual),
        KeyBinding::new("y", VisualYank, visual),
        KeyBinding::new("shift-y", VisualYankLine, visual),
        KeyBinding::new("c", VisualChange, visual),
        KeyBinding::new("s", VisualChange, visual),
        KeyBinding::new("shift-c", VisualChangeLine, visual),
        KeyBinding::new("shift-s", VisualChangeLine, visual),
        KeyBinding::new("shift-r", VisualChangeLine, visual),
        KeyBinding::new(">", VisualIndent, visual),
        KeyBinding::new("<", VisualOutdent, visual),
        KeyBinding::new("u", ConvertToLowerCase, visual),
        KeyBinding::new("shift-u", ConvertToUpperCase, visual),
        KeyBinding::new("~", VisualToggleCase, visual),
        KeyBinding::new("shift-j", VisualJoinLines, visual),
        KeyBinding::new("g shift-j", VisualJoinLinesNoWhitespace, visual),
        KeyBinding::new("p", Paste { before: false }, visual),
        KeyBinding::new("shift-p", Paste { before: true }, visual),
        KeyBinding::new("r", PushReplace, visual),
        KeyBinding::new("shift-i", InsertBefore, visual),
        KeyBinding::new("shift-a", InsertAfter, visual),
        KeyBinding::new("/", Search { backward: false }, visual),
        KeyBinding::new("?", Search { backward: true }, visual),
        KeyBinding::new("i", PushObject { around: false }, visual),
        KeyBinding::new("a", PushObject { around: true }, visual),
        // Text objects, after `i` or `a`.
        KeyBinding::new(
            "w",
            Word {
                ignore_punctuation: false,
            },
            object,
        ),
        KeyBinding::new(
            "shift-w",
            Word {
                ignore_punctuation: true,
            },
            object,
        ),
        KeyBinding::new("s", Sentence, object),
        KeyBinding::new("p", Paragraph, object),
        KeyBinding::new("'", Quotes, object),
        KeyBinding::new("\"", DoubleQuotes, object),
        KeyBinding::new("`", BackQuotes, object),
        KeyBinding::new("(", Parentheses, object),
        KeyBinding::new(")", Parentheses, object),
        KeyBinding::new("b", Parentheses, object),
        KeyBinding::new("[", SquareBrackets, object),
        KeyBinding::new("]", SquareBrackets, object),
        KeyBinding::new("r", SquareBrackets, object),
        KeyBinding::new("{", CurlyBrackets, object),
        KeyBinding::new("}", CurlyBrackets, object),
        KeyBinding::new("shift-b", CurlyBrackets, object),
        KeyBinding::new("<", AngleBrackets, object),
        KeyBinding::new(">", AngleBrackets, object),
        KeyBinding::new("e", EntireFile, object),
        KeyBinding::new("h", Section, object),
        KeyBinding::new("l", ListItem, object),
        KeyBinding::new("c", CodeBlock, object),
        // A key waiting for a character takes the next one typed; these
        // would otherwise reach the editor and edit.
        KeyBinding::new("escape", ClearOperators, waiting),
        KeyBinding::new("ctrl-c", ClearOperators, waiting),
        KeyBinding::new("ctrl-[", ClearOperators, waiting),
        KeyBinding::new("enter", ClearOperators, waiting),
        KeyBinding::new("tab", ClearOperators, waiting),
        KeyBinding::new("shift-tab", ClearOperators, waiting),
        KeyBinding::new("backspace", ClearOperators, waiting),
        KeyBinding::new("delete", ClearOperators, waiting),
        // `r` then Enter splits the line, as in Vim and Zed.
        KeyBinding::new(
            "enter",
            ReplaceWithNewline,
            Some("vim_operator == r > Input"),
        ),
        // Insert mode.
        KeyBinding::new("escape", NormalBefore, insert),
        KeyBinding::new("ctrl-c", NormalBefore, insert),
        KeyBinding::new("ctrl-[", NormalBefore, insert),
        KeyBinding::new("ctrl-w", DeleteToPreviousWordStart, insert),
        KeyBinding::new("ctrl-u", DeleteToBeginningOfLine, insert),
        KeyBinding::new("ctrl-t", InsertIndent, insert),
        KeyBinding::new("ctrl-d", InsertOutdent, insert),
    ];
    bindings.extend((1..=9).map(|n| KeyBinding::new(&n.to_string(), Number(n), control)));
    // After `0` as a motion and `%` as one, so they win while a count is
    // being typed.
    bindings.push(KeyBinding::new("0", Number(0), Some(COUNT)));
    bindings.push(KeyBinding::new("%", GoToPercentage, Some(COUNT)));
    bindings
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Normal,
    Insert,
    Visual,
    VisualLine,
}

impl Mode {
    fn label(self) -> &'static str {
        match self {
            Mode::Normal => "NORMAL",
            Mode::Insert => "INSERT",
            Mode::Visual => "VISUAL",
            Mode::VisualLine => "VISUAL LINE",
        }
    }

    pub(crate) fn is_visual(self) -> bool {
        matches!(self, Mode::Visual | Mode::VisualLine)
    }
}

/// A command waiting for a motion or object to say which text it acts on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Operator {
    Delete,
    Change,
    Yank,
    Indent,
    Outdent,
    Lowercase,
    Uppercase,
    OppositeCase,
    /// `J`, which acts on lines without waiting.
    Join,
    /// `gJ`.
    JoinNoSpace,
}

impl Operator {
    /// The name key bindings match it by, as `vim_operator == d`.
    fn id(self) -> &'static str {
        match self {
            Operator::Delete => "d",
            Operator::Change => "c",
            Operator::Yank => "y",
            Operator::Indent => "indent",
            Operator::Outdent => "outdent",
            Operator::Lowercase => "lowercase",
            Operator::Uppercase => "uppercase",
            Operator::OppositeCase => "opposite_case",
            Operator::Join => "join",
            Operator::JoinNoSpace => "join_no_space",
        }
    }

    /// The keys typed for it, for the mode indicator.
    fn keys(self) -> &'static str {
        match self {
            Operator::Delete => "d",
            Operator::Change => "c",
            Operator::Yank => "y",
            Operator::Indent => ">",
            Operator::Outdent => "<",
            Operator::Lowercase => "gu",
            Operator::Uppercase => "gU",
            Operator::OppositeCase => "g~",
            Operator::Join => "J",
            Operator::JoinNoSpace => "gJ",
        }
    }
}

/// A key waiting for the next one: `f` for the character to find, `r` for
/// the one to put in, `i` for the object to take.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Waiting {
    Find { forward: bool, till: bool },
    Replace,
    Object { around: bool },
}

impl Waiting {
    fn id(self) -> &'static str {
        match self {
            Waiting::Find {
                forward: true,
                till: false,
            } => "f",
            Waiting::Find {
                forward: true,
                till: true,
            } => "t",
            Waiting::Find {
                forward: false,
                till: false,
            } => "F",
            Waiting::Find {
                forward: false,
                till: true,
            } => "T",
            Waiting::Replace => "r",
            Waiting::Object { around: false } => "i",
            Waiting::Object { around: true } => "a",
        }
    }
}

/// Where Insert mode started after a change `.` repeats, to record what
/// it typed once it ends.
#[derive(Clone, Debug)]
pub(crate) struct InsertStart {
    pub(crate) change: Change,
    pub(crate) text: Rope,
    pub(crate) caret: usize,
}

/// An editor pane's Vim state while Vim keys are on.
#[derive(Clone, Debug)]
pub(crate) struct Vim {
    pub(crate) mode: Mode,
    pub(crate) operator: Option<Operator>,
    pub(crate) waiting: Option<Waiting>,
    /// The count before an operator, as the 2 of `2dw`, or before a motion.
    pre_count: Option<usize>,
    /// The count after an operator, as the 3 of `d3w`.
    post_count: Option<usize>,
    /// Where the last move up or down aimed, and the caret it left, so the
    /// next one keeps aiming there unless the caret moved since.
    goal: Option<(usize, Goal)>,
    /// In Visual mode, the character the selection started on and the one
    /// the caret is on, which motions move.
    pub(crate) anchor: usize,
    pub(crate) head: usize,
    /// The last Visual selection, for `gv`.
    pub(crate) last_visual: Option<(Mode, usize, usize)>,
    /// The last `f`, `t`, `F` or `T`, for `;` and `,`.
    pub(crate) last_find: Option<Motion>,
    /// The last search, for `n` and `N`.
    pub(crate) last_search: Option<search::Search>,
    /// The last change, for `.`.
    pub(crate) last_change: Option<Change>,
    pub(crate) insert_start: Option<InsertStart>,
    /// `.` is making a change again, which records nothing new.
    pub(crate) replaying: bool,
}

/// The largest count a command takes, so a mistyped `99999j` cannot stall
/// the window.
const MAX_COUNT: usize = 9999;

impl Vim {
    pub(crate) fn new() -> Self {
        Self {
            mode: Mode::Normal,
            operator: None,
            waiting: None,
            pre_count: None,
            post_count: None,
            goal: None,
            anchor: 0,
            head: 0,
            last_visual: None,
            last_find: None,
            last_search: None,
            last_change: None,
            insert_start: None,
            replaying: false,
        }
    }

    /// The pane's key context, which decides which bindings are live.
    /// Built on each render, so it is assembled directly rather than
    /// parsed from text.
    pub(crate) fn key_context(&self) -> KeyContext {
        let mut context = KeyContext::default();
        context.add("Vim");
        if let Some(waiting) = self.waiting {
            context.set("vim_mode", "waiting");
            context.set("vim_operator", waiting.id());
            return context;
        }
        match (self.mode, self.operator) {
            (Mode::Insert, _) => context.set("vim_mode", "insert"),
            (Mode::Normal, None) => {
                context.add("VimControl");
                context.set("vim_mode", "normal");
            }
            (Mode::Normal, Some(operator)) => {
                context.add("VimControl");
                context.set("vim_mode", "operator");
                context.set("vim_operator", operator.id());
            }
            (Mode::Visual | Mode::VisualLine, _) => {
                context.add("VimControl");
                context.set("vim_mode", "visual");
            }
        }
        let counting = match self.operator {
            None => self.pre_count.is_some(),
            Some(_) => self.post_count.is_some(),
        };
        if counting {
            context.add("VimCount");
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

    /// Drop a waiting operator, key and counts. Returns whether there were
    /// any.
    pub(crate) fn clear_operators(&mut self) -> bool {
        let had = self.operator.is_some()
            || self.waiting.is_some()
            || self.pre_count.is_some()
            || self.post_count.is_some();
        self.operator = None;
        self.waiting = None;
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
    /// shows them: counts, the waiting operator and key, as `2d3i`.
    pub(crate) fn status(&self) -> String {
        let mut status = String::new();
        if let Some(count) = self.pre_count {
            status.push_str(&count.to_string());
        }
        if let Some(operator) = self.operator {
            status.push_str(operator.keys());
        }
        if let Some(count) = self.post_count {
            status.push_str(&count.to_string());
        }
        if let Some(waiting) = self.waiting {
            status.push_str(waiting.id());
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
/// accent color, INSERT in green and VISUAL in yellow, and the keys typed
/// toward a command. Here the pill comes first, as it sits at the status
/// bar's left edge, so it stays put while keys are typed.
pub(crate) fn mode_indicator(mode: Mode, pending: SharedString, cx: &App) -> impl IntoElement {
    let theme = cx.theme();
    let (bg, fg) = match mode {
        Mode::Normal => (theme.primary, theme.primary_foreground),
        Mode::Insert => (theme.success, theme.success_foreground),
        Mode::Visual | Mode::VisualLine => (theme.warning, theme.warning_foreground),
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

/// Put `text` on the clipboard, as Zed does with `use_system_clipboard`
/// set to `always`, its default: every yank, delete and change. Whole
/// lines end in a newline, which is how `p` knows them, as in Zed.
pub(crate) fn write_register(text: String, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
}

/// The clipboard's text, from Vim or any other app.
pub(crate) fn read_register(cx: &App) -> Option<String> {
    cx.read_from_clipboard()?.text()
}

#[cfg(test)]
pub(crate) mod test {
    use gpui_kit::KeyBindingContextPredicate;
    use gpui_kit::component::input::Rope;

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

    fn depth(predicate: &str, context: &KeyContext) -> Option<usize> {
        let predicate = KeyBindingContextPredicate::parse(predicate).unwrap();
        let parse = |name| KeyContext::parse(name).unwrap();
        let stack = [parse("Workspace"), context.clone(), parse("Input")];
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
        assert_eq!(
            depth(INSERT, &KeyContext::parse("Workspace").unwrap()),
            None
        );
    }

    #[test]
    fn every_binding_parses() {
        assert!(bindings().len() > 150);
    }

    #[test]
    fn visual_and_waiting_keys_follow_the_mode() {
        let mut vim = Vim::new();
        vim.mode = Mode::Visual;
        let visual = vim.key_context();
        assert_eq!(depth(CONTROL, &visual), Some(3));
        assert_eq!(depth(VISUAL, &visual), Some(3));
        assert_eq!(depth(NORMAL, &visual), None);

        // `vi` waits for the object's key, and motions are off.
        vim.waiting = Some(Waiting::Object { around: false });
        let object = vim.key_context();
        assert_eq!(depth(OBJECT, &object), Some(3));
        assert_eq!(depth(WAITING, &object), Some(3));
        assert_eq!(depth(CONTROL, &object), None);
        assert_eq!(depth(VISUAL, &object), None);

        vim.mode = Mode::Normal;
        vim.push_operator(Operator::Delete);
        vim.waiting = Some(Waiting::Find {
            forward: true,
            till: true,
        });
        let find = vim.key_context();
        assert_eq!(depth(WAITING, &find), Some(3));
        assert_eq!(depth(OBJECT, &find), None);
        assert_eq!(depth(OPERATOR, &find), None);
        assert_eq!(vim.status(), "dt");

        vim.clear_operators();
        vim.push_operator(Operator::Indent);
        assert_eq!(
            depth("vim_operator == indent > Input", &vim.key_context()),
            Some(3)
        );
        assert_eq!(vim.status(), ">");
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
