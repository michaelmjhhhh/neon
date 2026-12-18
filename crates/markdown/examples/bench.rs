//! Times parsing a long generated note:
//! `cargo run --release -p markdown --example bench`.
//!
//! `-- <name> <seconds>` repeats one step for that long instead, to sample
//! it with a profiler.

use std::time::{Duration, Instant};

use markdown::{MarkdownDocument, Outline, PARSER_OPTIONS, count_words, events};

/// About 12,000 lines of mixed prose, lists, code, tables, callouts,
/// footnotes and Chinese text.
fn document(sections: usize) -> String {
    let mut text = String::new();
    for ix in 0..sections {
        text.push_str(&format!(
            "## Section {ix}\n\nSome *prose* with **bold**, `code`, ==marked== text and a \
             [link](https://example.com/{ix}). 在Moonlit里写Markdown很快。\n\n"
        ));
        text.push_str(
            "- item one\n- item two with [[Wiki]]\n  - nested\n1. first\n2. second\n- [ ] task\n- [x] done\n\n",
        );
        text.push_str("```rust\nfn main() {\n    println!(\"hi\");\n}\n```\n\n");
        text.push_str("| a | b |\n|:-|-:|\n| `x` | y |\n| 1 | 2 |\n\n");
        text.push_str(
            "> [!note] A callout\n> with *emphasis* and a footnote[^1].\n\n[^1]: The note.\n\n![image](a.png)\n\n",
        );
    }
    text
}

/// The median of `runs` timed runs, which shrugs off the odd run moved to
/// an efficiency core.
fn time(label: &str, runs: u32, mut f: impl FnMut()) {
    f();
    let mut times: Vec<Duration> = (0..runs)
        .map(|_| {
            let start = Instant::now();
            f();
            start.elapsed()
        })
        .collect();
    times.sort();
    let median = times[times.len() / 2];
    println!("{label:<36} {:>8.3} ms", median.as_secs_f64() * 1000.);
}

fn main() {
    let source = document(400);

    let mut args = std::env::args().skip(1);
    if let Some(step) = args.next() {
        let seconds: u64 = args.next().and_then(|s| s.parse().ok()).unwrap_or(10);
        let until = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < until {
            match step.as_str() {
                "parse" => drop(MarkdownDocument::parse(&source)),
                "outline" => drop(Outline::parse(&source)),
                "events" => drop(events(&source)),
                "words" => {
                    std::hint::black_box(count_words(&source));
                }
                _ => panic!("unknown step {step}"),
            }
        }
        return;
    }

    println!(
        "{} lines, {} KB",
        source.lines().count(),
        source.len() / 1024
    );
    time("parse alone (pulldown-cmark)", 200, || {
        pulldown_cmark::Parser::new_ext(&source, PARSER_OPTIONS)
            .into_offset_iter()
            .for_each(drop)
    });
    time("document", 200, || drop(MarkdownDocument::parse(&source)));
    let base_doc = MarkdownDocument::parse(&source);
    let edited = source.replacen("Some *prose*", "Some *edited prose*", 1);
    let mid_edited = {
        let mid = source.len() / 2;
        let at = source[mid..].find("Some *prose*").unwrap() + mid;
        let mut s = source.clone();
        s.replace_range(at..at + "Some *prose*".len(), "Some *edited prose*");
        s
    };
    time("document update (near start)", 200, || {
        drop(base_doc.update(&source, &edited));
    });
    time("document update (mid-doc)", 200, || {
        drop(base_doc.update(&source, &mid_edited));
    });
    time("outline", 200, || drop(Outline::parse(&source)));
    time("events, for export", 200, || drop(events(&source)));
    time("word count", 200, || {
        std::hint::black_box(count_words(&source));
    });
    let mut frees: Vec<Duration> = (0..200)
        .map(|_| {
            let document = MarkdownDocument::parse(&source);
            let start = Instant::now();
            drop(document);
            start.elapsed()
        })
        .collect();
    frees.sort();
    println!(
        "{:<36} {:>8.3} ms",
        "free a document",
        frees[frees.len() / 2].as_secs_f64() * 1000.
    );
}
