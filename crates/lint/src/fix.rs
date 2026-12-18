use std::ops::Range;

use crate::config::Config;
use crate::context::{Context, structure_signature};
use crate::{Edit, Finding, RuleName, rules};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FixMode {
    All,
    OnSave,
}

#[derive(Clone, Debug)]
struct AppliedEdit {
    range: Range<usize>,
    new_len: usize,
}

#[derive(Clone, Debug)]
pub struct FixOutcome {
    pub text: String,
    pub fixed: usize,
    pub rejected: Vec<RuleName>,
    passes: Vec<Vec<AppliedEdit>>,
}

impl FixOutcome {
    pub fn map_offset(&self, offset: usize) -> usize {
        self.passes
            .iter()
            .fold(offset, |offset, pass| shift(offset, pass))
    }
}

fn shift(offset: usize, pass: &[AppliedEdit]) -> usize {
    let mut shifted = offset as isize;
    for edit in pass {
        if edit.range.end <= offset {
            shifted += edit.new_len as isize - edit.range.len() as isize;
        } else {
            if edit.range.start < offset {
                shifted = shifted - (offset - edit.range.start) as isize
                    + (offset - edit.range.start).min(edit.new_len) as isize;
            }
            break;
        }
    }
    shifted.max(0) as usize
}

const MAX_PASSES: usize = 8;
const SEARCH_BUDGET: usize = 24;

pub fn fix(source: &str, config: &Config, mode: FixMode) -> Option<FixOutcome> {
    if config.is_ignored() {
        return None;
    }
    let collect = |context: &Context<'_>| {
        let mut findings = rules::run(context, config);
        findings.retain(|finding| {
            !finding.fix.is_empty() && (mode == FixMode::All || finding.fix_on_save)
        });
        findings
    };

    let (signature, mut findings) = {
        let context = Context::parse_checked(source);
        (context.signature, collect(&context))
    };
    if findings.is_empty() {
        return None;
    }
    let mut text = source.to_string();
    let mut fixed = 0;
    let mut passes = Vec::new();
    let mut budget = SEARCH_BUDGET;
    for _ in 0..MAX_PASSES {
        let mut chosen = select(&findings);
        if chosen.is_empty() {
            break;
        }
        let mut edits = edits_of(&findings, &chosen);
        let mut candidate = apply(&text, &edits);
        let mut next = findings_if_kept(&candidate, signature, &collect);
        if next.is_none() {
            let good = keep_structure(&text, signature, &findings, &chosen, &mut budget);
            if good.is_empty() {
                break;
            }
            chosen = good;
            edits = edits_of(&findings, &chosen);
            candidate = apply(&text, &edits);
            next = findings_if_kept(&candidate, signature, &collect);
            if next.is_none() {
                break;
            }
        }
        passes.push(lengths(&edits));
        text = candidate;
        fixed += chosen.len();
        findings = next.unwrap_or_default();
    }
    let mut rejected: Vec<RuleName> = Vec::new();
    for finding in &findings {
        if !rejected.contains(&finding.rule) {
            rejected.push(finding.rule.clone());
        }
    }
    if fixed == 0 && rejected.is_empty() {
        return None;
    }
    Some(FixOutcome {
        text,
        fixed,
        rejected,
        passes,
    })
}

fn findings_if_kept(
    candidate: &str,
    signature: u64,
    collect: &impl Fn(&Context<'_>) -> Vec<Finding>,
) -> Option<Vec<Finding>> {
    let context = Context::parse_checked(candidate);
    (context.signature == signature).then(|| collect(&context))
}

fn keep_structure(
    text: &str,
    signature: u64,
    findings: &[Finding],
    chosen: &[usize],
    budget: &mut usize,
) -> Vec<usize> {
    let mut rules: Vec<Vec<usize>> = Vec::new();
    for &ix in chosen {
        match rules
            .iter_mut()
            .find(|rule| findings[rule[0]].rule == findings[ix].rule)
        {
            Some(rule) => rule.push(ix),
            None => rules.push(vec![ix]),
        }
    }
    let mut good = Vec::new();
    let mut bad_rules = Vec::new();
    search(
        text,
        signature,
        findings,
        &rules,
        budget,
        &mut good,
        &mut bad_rules,
    );
    for rule in bad_rules {
        let singles: Vec<Vec<usize>> = rule.iter().map(|ix| vec![*ix]).collect();
        search(
            text,
            signature,
            findings,
            &singles,
            budget,
            &mut good,
            &mut Vec::new(),
        );
    }
    good
}

const PARALLEL_SEARCH_BYTES: usize = 16 * 1024;

fn search(
    text: &str,
    signature: u64,
    findings: &[Finding],
    groups: &[Vec<usize>],
    budget: &mut usize,
    good: &mut Vec<usize>,
    bad: &mut Vec<Vec<usize>>,
) {
    if groups.len() < 2 {
        bad.extend(groups.iter().cloned());
        return;
    }
    let (left, right) = groups.split_at(groups.len() / 2);
    if text.len() >= PARALLEL_SEARCH_BYTES && *budget >= 2 {
        *budget -= 2;
        let check = |half: &[Vec<usize>]| {
            let members: Vec<usize> = half.iter().flatten().copied().collect();
            let candidate = apply(text, &edits_of(findings, &members));
            let ok = structure_signature(&candidate) == signature;
            (members, ok)
        };
        let ((left_members, left_ok), (right_members, right_ok)) =
            rayon::join(|| check(left), || check(right));
        match (left_ok, right_ok) {
            (true, true) => {
                good.extend(left_members);
                good.extend(right_members);
            }
            (true, false) => {
                good.extend(left_members);
                search(text, signature, findings, right, budget, good, bad);
            }
            (false, true) => {
                search(text, signature, findings, left, budget, good, bad);
                good.extend(right_members);
            }
            (false, false) => {
                if left.len() >= 2 && right.len() >= 2 && *budget >= 2 {
                    let mut left_budget = *budget / 2;
                    let mut right_budget = *budget - left_budget;
                    let ((l_good, l_bad), (r_good, r_bad)) = rayon::join(
                        || {
                            let (mut g, mut b) = (Vec::new(), Vec::new());
                            search(text, signature, findings, left, &mut left_budget, &mut g, &mut b);
                            (g, b)
                        },
                        || {
                            let (mut g, mut b) = (Vec::new(), Vec::new());
                            search(text, signature, findings, right, &mut right_budget, &mut g, &mut b);
                            (g, b)
                        },
                    );
                    *budget = left_budget + right_budget;
                    good.extend(l_good);
                    bad.extend(l_bad);
                    good.extend(r_good);
                    bad.extend(r_bad);
                } else {
                    search(text, signature, findings, left, budget, good, bad);
                    search(text, signature, findings, right, budget, good, bad);
                }
            }
        }
        return;
    }
    for half in [left, right] {
        if *budget == 0 {
            bad.extend(half.iter().cloned());
            continue;
        }
        *budget -= 1;
        let members: Vec<usize> = half.iter().flatten().copied().collect();
        let candidate = apply(text, &edits_of(findings, &members));
        if structure_signature(&candidate) == signature {
            good.extend(members);
        } else {
            search(text, signature, findings, half, budget, good, bad);
        }
    }
}

fn select(findings: &[Finding]) -> Vec<usize> {
    let mut accepted: Vec<Edit> = Vec::with_capacity(findings.len());
    let mut chosen = Vec::with_capacity(findings.len());
    'findings: for (ix, finding) in findings.iter().enumerate() {
        if let [edit] = finding.fix.as_slice()
            && accepted
                .last()
                .is_none_or(|last| last.range.end < edit.range.start)
        {
            accepted.push(edit.clone());
            chosen.push(ix);
            continue;
        }
        for edit in &finding.fix {
            if conflicts(&accepted, edit) {
                continue 'findings;
            }
        }
        for edit in &finding.fix {
            if accepted.last().is_none_or(|last| {
                (last.range.start, last.range.end) <= (edit.range.start, edit.range.end)
            }) {
                accepted.push(edit.clone());
            } else {
                let at = accepted.partition_point(|other| {
                    (other.range.start, other.range.end) <= (edit.range.start, edit.range.end)
                });
                accepted.insert(at, edit.clone());
            }
        }
        chosen.push(ix);
    }
    chosen
}

fn edits_of(findings: &[Finding], chosen: &[usize]) -> Vec<Edit> {
    let mut edits: Vec<Edit> = chosen
        .iter()
        .flat_map(|ix| findings[*ix].fix.iter().cloned())
        .collect();
    edits.sort_by_key(|edit| (edit.range.start, edit.range.end));
    edits.dedup();
    edits
}

fn conflicts(accepted: &[Edit], edit: &Edit) -> bool {
    let range = &edit.range;
    let start = accepted.partition_point(|other| other.range.start < range.start);
    let end = accepted.partition_point(|other| other.range.start <= range.end);
    let earlier = start.checked_sub(1).map(|ix| &accepted[ix]);
    earlier
        .into_iter()
        .chain(&accepted[start..end])
        .any(|other| {
            if other == edit {
                return false;
            }
            let other = &other.range;
            match (range.is_empty(), other.is_empty()) {
                (true, true) => range.start == other.start,
                (true, false) => other.start < range.start && range.start < other.end,
                (false, true) => range.start < other.start && other.start < range.end,
                (false, false) => range.start < other.end && other.start < range.end,
            }
        })
}

fn apply(text: &str, edits: &[Edit]) -> String {
    let grows: isize = edits
        .iter()
        .map(|edit| edit.text.len() as isize - edit.range.len() as isize)
        .sum();
    let mut out = String::with_capacity((text.len() as isize + grows.max(0)) as usize);
    let mut at = 0;
    for edit in edits {
        out.push_str(&text[at..edit.range.start]);
        out.push_str(&edit.text);
        at = edit.range.end;
    }
    out.push_str(&text[at..]);
    out
}

fn lengths(edits: &[Edit]) -> Vec<AppliedEdit> {
    edits
        .iter()
        .map(|edit| AppliedEdit {
            range: edit.range.clone(),
            new_len: edit.text.len(),
        })
        .collect()
}

pub fn minimal_edit(old: &str, new: &str) -> Option<Edit> {
    if old == new {
        return None;
    }
    let (old_bytes, new_bytes) = (old.as_bytes(), new.as_bytes());
    let mut prefix = old_bytes
        .iter()
        .zip(new_bytes)
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(prefix) || !new.is_char_boundary(prefix) {
        prefix -= 1;
    }
    let max_suffix = old.len().min(new.len()) - prefix;
    let mut suffix = old_bytes
        .iter()
        .rev()
        .zip(new_bytes.iter().rev())
        .take(max_suffix)
        .take_while(|(a, b)| a == b)
        .count();
    while !old.is_char_boundary(old.len() - suffix) || !new.is_char_boundary(new.len() - suffix) {
        suffix -= 1;
    }
    Some(Edit {
        range: prefix..old.len() - suffix,
        text: new[prefix..new.len() - suffix].to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(range: Range<usize>, text: &str) -> Edit {
        Edit {
            range,
            text: text.into(),
        }
    }

    #[test]
    fn overlapping_edits_conflict() {
        let accepted = vec![edit(2..2, "x"), edit(4..8, "")];
        assert!(!conflicts(&accepted, &edit(0..2, "")));
        assert!(!conflicts(&accepted, &edit(2..4, "")));
        assert!(conflicts(&accepted, &edit(2..2, "y")));
        assert!(!conflicts(&accepted, &edit(2..2, "x")));
        assert!(conflicts(&accepted, &edit(5..6, "")));
        assert!(conflicts(&accepted, &edit(6..6, "")));
        assert!(!conflicts(&accepted, &edit(8..8, "")));
        assert!(conflicts(&accepted, &edit(1..3, "")));
        assert!(conflicts(&[edit(0..10, "")], &edit(5..6, "")));
    }

    #[test]
    fn whole_document_fixes_settle() {
        let config = Config::default();
        let source = "# Title ##\nText  \n\n\n\n```\ncode  \n```\nmore\n\n\n";
        let outcome = fix(source, &config, FixMode::OnSave).unwrap();
        assert_eq!(
            outcome.text,
            "# Title\n\nText\n\n```\ncode  \n```\n\nmore\n"
        );
        assert!(outcome.rejected.is_empty());
        assert!(fix(&outcome.text, &config, FixMode::OnSave).is_none());
    }

    #[test]
    fn offsets_follow_the_fixes() {
        let config = Config::default();
        let source = "a  \n\n\n\nb\n";
        let outcome = fix(source, &config, FixMode::All).unwrap();
        assert_eq!(outcome.text, "a\n\nb\n");
        assert_eq!(outcome.map_offset(0), 0);
        assert_eq!(outcome.map_offset(2), 1);
        assert_eq!(&outcome.text[outcome.map_offset(7)..], "b\n");
    }

    #[test]
    fn minimal_edits_cover_only_the_change() {
        assert_eq!(minimal_edit("abc", "abc"), None);
        assert_eq!(minimal_edit("a  \nb", "a\nb"), Some(edit(1..3, "")));
        assert_eq!(minimal_edit("aXa", "aYa"), Some(edit(1..2, "Y")));
        assert_eq!(minimal_edit("中文", "中 文"), Some(edit(3..3, " ")));
        assert_eq!(minimal_edit("aa", "aaa"), Some(edit(2..2, "a")));
        assert_eq!(minimal_edit("é", "ê"), Some(edit(0..2, "ê")));
    }

    #[test]
    fn fast_structure_signature_matches_checked_context() {
        let doc = "\
---
title: Test
---

# Heading 1

Some *emphasis*, **strong**, `code`, $x+y$, [link][ref], ![img](a.png \"t\"), and note[^1].

- [x] done
- [ ] todo

```rust
fn main() { let x = 1; }
```

| a | b |
|:-|-:|
| 1 | 2 |

> [!note] Callout
> line one  
> line two

---

<div>html</div>

[^1]: Footnote body.

[ref]: https://example.com
";
        assert_eq!(
            structure_signature(doc),
            Context::parse_checked(doc).signature
        );
    }
}
