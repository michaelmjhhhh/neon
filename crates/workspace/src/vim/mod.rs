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
pub(crate) struct FindForward {
    pub(crate) before: bool,
}

#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = vim, no_json)]
pub(crate) struct FindBackward {
    pub(crate) after: bool,
}

#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = vim, no_json)]
pub(crate) struct Search {
    pub(crate) backward: bool,
}

#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = vim, no_json)]
pub(crate) struct PushObject {
    pub(crate) around: bool,
}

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

#[derive(Clone, Debug, PartialEq, gpui_kit::Action)]
#[action(namespace = vim, no_json)]
pub(crate) struct Number(pub(crate) usize);

// EXTERNAL(gpui-kit): Matching `> Input` puts these bindings at the editor's context depth so they override gpui-kit's Input bindings when registered after them.
const CONTROL: &str = "VimControl > Input";
const COUNT: &str = "(VimControl && VimCount) > Input";
const NORMAL: &str = "vim_mode == normal > Input";
const OPERATOR: &str = "vim_mode == operator > Input";
const VISUAL: &str = "vim_mode == visual > Input";
const WAITING: &str = "vim_mode == waiting > Input";
const OBJECT: &str = "(vim_operator == i || vim_operator == a) > Input";
const INSERT: &str = "vim_mode == insert > Input";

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
        KeyBinding::new("tab", Tab, control),
        KeyBinding::new("shift-tab", Tab, control),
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
        KeyBinding::new("escape", ClearOperators, waiting),
        KeyBinding::new("ctrl-c", ClearOperators, waiting),
        KeyBinding::new("ctrl-[", ClearOperators, waiting),
        KeyBinding::new("enter", ClearOperators, waiting),
        KeyBinding::new("tab", ClearOperators, waiting),
        KeyBinding::new("shift-tab", ClearOperators, waiting),
        KeyBinding::new("backspace", ClearOperators, waiting),
        KeyBinding::new("delete", ClearOperators, waiting),
        KeyBinding::new(
            "enter",
            ReplaceWithNewline,
            Some("vim_operator == r > Input"),
        ),
        KeyBinding::new("escape", NormalBefore, insert),
        KeyBinding::new("ctrl-c", NormalBefore, insert),
        KeyBinding::new("ctrl-[", NormalBefore, insert),
        KeyBinding::new("ctrl-w", DeleteToPreviousWordStart, insert),
        KeyBinding::new("ctrl-u", DeleteToBeginningOfLine, insert),
        KeyBinding::new("ctrl-t", InsertIndent, insert),
        KeyBinding::new("ctrl-d", InsertOutdent, insert),
    ];
    bindings.extend((1..=9).map(|n| KeyBinding::new(&n.to_string(), Number(n), control)));
    // EXTERNAL(gpui): Later bindings at the same context depth win, so `0` and `%` for counts must follow their motion bindings.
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
    Join,
    JoinNoSpace,
}

impl Operator {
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

#[derive(Clone, Debug)]
pub(crate) struct InsertStart {
    pub(crate) change: Change,
    pub(crate) text: Rope,
    pub(crate) caret: usize,
}

#[derive(Clone, Copy, Debug)]
struct CaretGoal {
    caret: usize,
    goal: Goal,
}

#[derive(Clone, Debug)]
pub(crate) struct Vim {
    pub(crate) mode: Mode,
    pub(crate) operator: Option<Operator>,
    pub(crate) waiting: Option<Waiting>,
    pre_count: Option<usize>,
    post_count: Option<usize>,
    goal: Option<CaretGoal>,
    pub(crate) anchor: usize,
    pub(crate) head: usize,
    pub(crate) last_visual: Option<(Mode, usize, usize)>,
    pub(crate) last_find: Option<Motion>,
    pub(crate) last_search: Option<search::Search>,
    pub(crate) last_change: Option<Change>,
    pub(crate) insert_start: Option<InsertStart>,
    pub(crate) replaying: bool,
}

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

    pub(crate) fn goal_at(&self, caret: usize) -> Option<Goal> {
        self.goal
            .filter(|saved| saved.caret == caret)
            .map(|saved| saved.goal)
    }

    pub(crate) fn set_goal(&mut self, caret: usize, goal: Option<Goal>) {
        self.goal = goal.map(|goal| CaretGoal { caret, goal });
    }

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

pub(crate) fn write_register(text: String, cx: &mut App) {
    cx.write_to_clipboard(ClipboardItem::new_string(text));
}

pub(crate) fn read_register(cx: &App) -> Option<String> {
    cx.read_from_clipboard()?.text()
}

#[cfg(test)]
pub(crate) mod test {
    use gpui_kit::KeyBindingContextPredicate;
    use gpui_kit::component::input::Rope;

    use super::*;

    pub(crate) fn at(marked: &str) -> (Rope, usize) {
        let offset = marked.find('|').expect("a caret");
        (Rope::from(marked.replacen('|', "", 1).as_str()), offset)
    }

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
