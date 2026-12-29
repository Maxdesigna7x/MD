//! Markdown parser using pulldown-cmark + linkify, producing structured blocks
//! matching MD/src/render.rs and MD/src/blocks.rs.
use crate::highlight::{self, ColorSpan};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, Options, Parser, Tag, TagEnd};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct RunStyle {
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub muted: bool,
    pub quote: bool,
    pub link: Option<String>,
}

#[derive(Clone, Debug)]
pub struct TextRun {
    pub text: String,
    pub style: RunStyle,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParaKind {
    Heading(u8), // 1, 2, 3
    Normal,
    Quote,
    ListItem { indent: u8 },
    Rule,
}

#[derive(Clone, Debug)]
#[allow(dead_code)]
pub enum DocItem {
    Paragraph {
        kind: ParaKind,
        runs: Vec<TextRun>,
        source_char: usize,
    },
    CodeBlock {
        lang: String,
        text: String,
        spans: Vec<ColorSpan>,
        source_char: usize,
    },
    Table {
        align: Vec<Alignment>,
        rows: Vec<Vec<Vec<TextRun>>>,
        source_char: usize,
    },
    Image {
        alt: String,
        url: String,
        source_char: usize,
    },
}

impl DocItem {
    pub fn heading_slug(&self) -> Option<String> {
        if let DocItem::Paragraph {
            kind: ParaKind::Heading(_),
            runs,
            ..
        } = self
        {
            let title: String = runs.iter().map(|r| r.text.as_str()).collect();
            let slug: String = title
                .to_lowercase()
                .chars()
                .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
                .map(|c| if c == ' ' { '-' } else { c })
                .collect();
            Some(slug)
        } else {
            None
        }
    }
}

#[derive(Default)]
pub struct ParsedDoc {
    pub items: Vec<DocItem>,
    pub anchors: Vec<(usize, usize)>, // (source_char_offset, item_index)
    pub heavy: bool,
}

pub fn web_spans(text: &str, mut emit: impl FnMut(&str, Option<String>)) {
    if !text.contains('.') && !text.contains("://") {
        emit(text, None);
        return;
    }
    let mut finder = linkify::LinkFinder::new();
    finder
        .kinds(&[linkify::LinkKind::Url])
        .url_must_have_scheme(false);
    for span in finder.spans(text) {
        let part = span.as_str();
        let target = if span.kind().is_none() {
            None
        } else if part.starts_with("www.") {
            Some(format!("https://{part}"))
        } else if part.starts_with("https://") || part.starts_with("http://") {
            Some(part.to_owned())
        } else {
            None
        };
        emit(part, target);
    }
}

fn push_run(runs: &mut Vec<TextRun>, text: &str, style: RunStyle) {
    if text.is_empty() {
        return;
    }
    if let Some(last) = runs.last_mut() {
        if last.style == style {
            last.text.push_str(text);
            return;
        }
    }
    runs.push(TextRun {
        text: text.to_owned(),
        style,
    });
}

pub fn parse(source: &str) -> ParsedDoc {
    let mut doc = ParsedDoc::default();
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut events = pulldown_cmark::TextMergeWithOffset::new(
        Parser::new_ext(source, options).into_offset_iter(),
    );

    let mut cur_kind: Option<ParaKind> = None;
    let mut cur_runs: Vec<TextRun> = Vec::new();
    let mut cur_src_char: usize = 0;
    let mut style = RunStyle::default();
    let mut lists: Vec<Option<u64>> = Vec::new();
    let mut in_image: Option<(String, String, usize)> = None; // (url, alt, src_char)

    let mut byte_pos = 0usize;
    let mut char_pos = 0usize;
    let mut panel_count = 0usize;
    let mut total_cells = 0usize;
    let mut image_count = 0usize;

    let flush_para = |doc: &mut ParsedDoc,
                      cur_kind: &mut Option<ParaKind>,
                      cur_runs: &mut Vec<TextRun>,
                      cur_src_char: usize| {
        if let Some(kind) = cur_kind.take() {
            if !cur_runs.is_empty() || matches!(kind, ParaKind::Rule) {
                let idx = doc.items.len();
                doc.items.push(DocItem::Paragraph {
                    kind,
                    runs: std::mem::take(cur_runs),
                    source_char: cur_src_char,
                });
                if doc.anchors.last().is_none_or(|a| a.1 < idx) {
                    doc.anchors.push((cur_src_char, idx));
                }
            }
        }
        cur_runs.clear();
    };

    while let Some((event, range)) = events.next() {
        if range.start >= byte_pos {
            char_pos += source[byte_pos..range.start].chars().count();
            byte_pos = range.start;
        }

        if let Some((_, ref mut alt, _)) = in_image {
            match event {
                Event::Text(t) | Event::Code(t) => alt.push_str(&t),
                Event::End(TagEnd::Image) => {
                    let (url, alt, sc) = in_image.take().unwrap();
                    image_count += 1;
                    let idx = doc.items.len();
                    doc.items.push(DocItem::Image {
                        alt,
                        url,
                        source_char: sc,
                    });
                    if doc.anchors.last().is_none_or(|a| a.1 < idx) {
                        doc.anchors.push((sc, idx));
                    }
                }
                _ => {}
            }
            continue;
        }

        match event {
            Event::Start(tag) => match tag {
                Tag::Heading { level, .. } => {
                    flush_para(&mut doc, &mut cur_kind, &mut cur_runs, cur_src_char);
                    cur_kind = Some(ParaKind::Heading((level as u8).min(3)));
                    cur_src_char = char_pos;
                }
                Tag::Paragraph => {
                    if cur_kind.is_none() {
                        cur_kind = Some(ParaKind::Normal);
                        cur_src_char = char_pos;
                    }
                }
                Tag::BlockQuote(_) => {
                    flush_para(&mut doc, &mut cur_kind, &mut cur_runs, cur_src_char);
                    cur_kind = Some(ParaKind::Quote);
                    cur_src_char = char_pos;
                    style.quote = true;
                    style.italic = true;
                    push_run(&mut cur_runs, "┃  ", style.clone());
                }
                Tag::List(start) => {
                    flush_para(&mut doc, &mut cur_kind, &mut cur_runs, cur_src_char);
                    lists.push(start);
                }
                Tag::Item => {
                    flush_para(&mut doc, &mut cur_kind, &mut cur_runs, cur_src_char);
                    let indent = lists.len().saturating_sub(1) as u8;
                    cur_kind = Some(ParaKind::ListItem { indent });
                    cur_src_char = char_pos;
                    let mut prefix_style = RunStyle::default();
                    prefix_style.muted = true;
                    if indent > 0 {
                        push_run(&mut cur_runs, &"    ".repeat(indent as usize), RunStyle::default());
                    }
                    if let Some(Some(n)) = lists.last_mut() {
                        push_run(&mut cur_runs, &format!("{n}.  "), prefix_style);
                        *n += 1;
                    } else {
                        push_run(&mut cur_runs, "•   ", prefix_style);
                    }
                }
                Tag::Strong => style.bold = true,
                Tag::Emphasis => style.italic = true,
                Tag::Strikethrough => style.strike = true,
                Tag::Link { dest_url, .. } => style.link = Some(dest_url.into_string()),
                Tag::Image { dest_url, .. } => {
                    flush_para(&mut doc, &mut cur_kind, &mut cur_runs, cur_src_char);
                    in_image = Some((dest_url.into_string(), String::new(), char_pos));
                }
                Tag::CodeBlock(kind) => {
                    flush_para(&mut doc, &mut cur_kind, &mut cur_runs, cur_src_char);
                    let sc = char_pos;
                    let lang = match kind {
                        CodeBlockKind::Fenced(s) => {
                            s.split_whitespace().next().unwrap_or("").to_lowercase()
                        }
                        _ => String::new(),
                    };
                    let mut text = String::new();
                    for (ev, _) in events.by_ref() {
                        match ev {
                            Event::End(TagEnd::CodeBlock) => break,
                            Event::Text(t) => text.push_str(&t),
                            _ => {}
                        }
                    }
                    if text.ends_with('\n') {
                        text.pop();
                    }
                    let spans = highlight::highlight(&lang, &text);
                    panel_count += 1;
                    total_cells += 1;
                    let idx = doc.items.len();
                    doc.items.push(DocItem::CodeBlock {
                        lang,
                        text,
                        spans,
                        source_char: sc,
                    });
                    doc.anchors.push((sc, idx));
                }
                Tag::Table(align) => {
                    flush_para(&mut doc, &mut cur_kind, &mut cur_runs, cur_src_char);
                    let sc = char_pos;
                    let mut rows: Vec<Vec<Vec<TextRun>>> = Vec::new();
                    let mut row: Vec<Vec<TextRun>> = Vec::new();
                    let mut cell: Vec<TextRun> = Vec::new();
                    let mut cstyle = RunStyle::default();
                    for (ev, _) in events.by_ref() {
                        match ev {
                            Event::End(TagEnd::Table) => break,
                            Event::End(TagEnd::TableHead | TagEnd::TableRow) => {
                                total_cells += row.len();
                                rows.push(std::mem::take(&mut row));
                            }
                            Event::End(TagEnd::TableCell) => {
                                row.push(std::mem::take(&mut cell));
                            }
                            Event::Start(Tag::Strong) => cstyle.bold = true,
                            Event::End(TagEnd::Strong) => cstyle.bold = false,
                            Event::Start(Tag::Emphasis) => cstyle.italic = true,
                            Event::End(TagEnd::Emphasis) => cstyle.italic = false,
                            Event::Start(Tag::Strikethrough) => cstyle.strike = true,
                            Event::End(TagEnd::Strikethrough) => cstyle.strike = false,
                            Event::Start(Tag::Link { dest_url, .. }) => {
                                cstyle.link = Some(dest_url.into_string());
                            }
                            Event::End(TagEnd::Link) => cstyle.link = None,
                            Event::Text(t) if cstyle.link.is_none() => {
                                web_spans(&t, |part, url| {
                                    let mut st = cstyle.clone();
                                    st.link = url;
                                    push_run(&mut cell, part, st);
                                });
                            }
                            Event::Text(t) => push_run(&mut cell, &t, cstyle.clone()),
                            Event::InlineHtml(t)
                                if matches!(t.as_ref(), "<br>" | "<br/>" | "<br />") =>
                            {
                                push_run(&mut cell, "\n", cstyle.clone());
                            }
                            Event::InlineHtml(t) => push_run(&mut cell, &t, cstyle.clone()),
                            Event::Code(t) => {
                                let mut st = cstyle.clone();
                                st.code = true;
                                push_run(&mut cell, &t, st);
                            }
                            _ => {}
                        }
                    }
                    panel_count += 1;
                    let idx = doc.items.len();
                    doc.items.push(DocItem::Table {
                        align,
                        rows,
                        source_char: sc,
                    });
                    doc.anchors.push((sc, idx));
                }
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Heading(_) | TagEnd::Paragraph | TagEnd::Item => {
                    flush_para(&mut doc, &mut cur_kind, &mut cur_runs, cur_src_char);
                }
                TagEnd::BlockQuote(_) => {
                    style.quote = false;
                    style.italic = false;
                    flush_para(&mut doc, &mut cur_kind, &mut cur_runs, cur_src_char);
                }
                TagEnd::List(_) => {
                    lists.pop();
                    flush_para(&mut doc, &mut cur_kind, &mut cur_runs, cur_src_char);
                }
                TagEnd::Strong => style.bold = false,
                TagEnd::Emphasis => style.italic = false,
                TagEnd::Strikethrough => style.strike = false,
                TagEnd::Link => style.link = None,
                _ => {}
            },
            Event::Text(t) => {
                if cur_kind.is_none() {
                    cur_kind = Some(ParaKind::Normal);
                    cur_src_char = char_pos;
                }
                if style.link.is_some() {
                    push_run(&mut cur_runs, &t, style.clone());
                } else {
                    web_spans(&t, |part, url| {
                        let mut st = style.clone();
                        if url.is_some() {
                            st.link = url;
                        }
                        push_run(&mut cur_runs, part, st);
                    });
                }
            }
            Event::Html(t) | Event::InlineHtml(t) => {
                if cur_kind.is_none() {
                    cur_kind = Some(ParaKind::Normal);
                    cur_src_char = char_pos;
                }
                let mut st = style.clone();
                st.muted = true;
                push_run(&mut cur_runs, &t, st);
            }
            Event::Code(t) => {
                if cur_kind.is_none() {
                    cur_kind = Some(ParaKind::Normal);
                    cur_src_char = char_pos;
                }
                let mut st = style.clone();
                st.code = true;
                push_run(&mut cur_runs, &t, st);
            }
            Event::SoftBreak => {
                push_run(&mut cur_runs, " ", style.clone());
            }
            Event::HardBreak => {
                push_run(&mut cur_runs, "\n", style.clone());
            }
            Event::Rule => {
                flush_para(&mut doc, &mut cur_kind, &mut cur_runs, cur_src_char);
                let idx = doc.items.len();
                let mut st = RunStyle::default();
                st.muted = true;
                doc.items.push(DocItem::Paragraph {
                    kind: ParaKind::Rule,
                    runs: vec![TextRun {
                        text: "━━━━━━━━━━━━━━━━━━━━".into(),
                        style: st,
                    }],
                    source_char: char_pos,
                });
                doc.anchors.push((char_pos, idx));
            }
            Event::TaskListMarker(done) => {
                if let Some(last) = cur_runs.last_mut() {
                    if last.text == "•   " {
                        last.text = if done { "☑  ".into() } else { "☐  ".into() };
                        last.style.muted = false;
                        continue;
                    }
                }
                push_run(&mut cur_runs, if done { "☑  " } else { "☐  " }, RunStyle::default());
            }
            _ => {}
        }
    }
    flush_para(&mut doc, &mut cur_kind, &mut cur_runs, cur_src_char);
    doc.heavy = source.chars().count() > 32_000
        || panel_count > 8
        || total_cells > 48
        || image_count > 0;
    doc
}
