//! Liest Markdown und zeigt es an.
//!
//! Der Text kommt von anderen Personen und gilt als fremd. Darum entsteht hier
//! nie HTML als Text: Aus dem Markdown wird ein Baum mit wenigen erlaubten
//! Teilen, und daraus baut die Oberfläche einzelne Elemente. Eingefügtes HTML
//! ist nur Text und steht sichtbar da.

use ep_core::Id;
use leptos::prelude::*;
use pulldown_cmark::{Event, LinkType, Options, Parser, Tag, TextMergeStream};

use crate::{route::Route, state::app_state};

/// Tiefer Verschachteltes erscheint ohne eigenes Element. Ohne Grenze könnte
/// eine Seite aus lauter `>` die App zum Absturz bringen.
const MAX_DEPTH: usize = 24;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Node {
    Text(String),
    Code(String),
    LineBreak,
    Rule,
    Element(Kind, Vec<Node>),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Kind {
    Paragraph,
    /// Ebene 1 bis 6, wie im Markdown.
    Heading(u8),
    Quote,
    CodeBlock,
    BulletList,
    /// Mit der Nummer des ersten Punkts.
    NumberedList(u64),
    Item,
    Table,
    TableHead,
    TableRow,
    TableCell,
    Emphasis,
    Strong,
    Strikethrough,
    Link(Target),
    /// Ohne eigenes Element, etwa bei einer unerlaubten Adresse.
    Plain,
}

/// Wohin ein Link führt.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    App(Route),
    /// Eine Adresse, die mit einem erlaubten Anfang beginnt.
    Outside(String),
}

impl Target {
    fn parse(address: &str) -> Option<Self> {
        if address.starts_with("#/") {
            return match Route::parse(address) {
                Route::Unknown => None,
                route => Some(Self::App(route)),
            };
        }
        // Alles andere, vor allem `javascript:` und `data:`, bleibt Text.
        ["https:", "http:", "mailto:", "tel:"]
            .iter()
            .any(|scheme| {
                address
                    .get(..scheme.len())
                    .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
            })
            .then(|| Self::Outside(address.to_owned()))
    }
}

pub fn parse(text: &str) -> Vec<Node> {
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH;
    let mut tree = Tree::default();
    for event in TextMergeStream::new(Parser::new_ext(text, options)) {
        match event {
            Event::Start(tag) => tree.open(kind(tag)),
            Event::End(_) => tree.close(),
            Event::Text(text) => tree.add_text(&text),
            Event::Code(text) => tree.add(Node::Code(text.into_string())),
            Event::Html(html) | Event::InlineHtml(html) => {
                tree.add(Node::Text(html.into_string()));
            }
            // Ein Zeilenumbruch im Text ist auch einer in der Anzeige. Das
            // erwartet, wer Markdown nicht kennt.
            Event::SoftBreak | Event::HardBreak => tree.add(Node::LineBreak),
            Event::Rule => tree.add(Node::Rule),
            // Kommen nur mit Erweiterungen vor, die oben nicht eingeschaltet sind.
            Event::InlineMath(text) | Event::DisplayMath(text) | Event::FootnoteReference(text) => {
                tree.add(Node::Text(text.into_string()));
            }
            Event::TaskListMarker(_) => {}
        }
    }
    tree.finish()
}

fn kind(tag: Tag<'_>) -> Kind {
    match tag {
        Tag::Paragraph | Tag::HtmlBlock => Kind::Paragraph,
        Tag::Heading { level, .. } => Kind::Heading(level as u8),
        Tag::BlockQuote(_) => Kind::Quote,
        Tag::CodeBlock(_) => Kind::CodeBlock,
        Tag::List(None) => Kind::BulletList,
        Tag::List(Some(first)) => Kind::NumberedList(first),
        Tag::Item => Kind::Item,
        Tag::Table(_) => Kind::Table,
        Tag::TableHead => Kind::TableHead,
        Tag::TableRow => Kind::TableRow,
        Tag::TableCell => Kind::TableCell,
        Tag::Emphasis => Kind::Emphasis,
        Tag::Strong => Kind::Strong,
        Tag::Strikethrough => Kind::Strikethrough,
        Tag::Link {
            link_type: LinkType::Email,
            dest_url,
            ..
        } => Kind::Link(Target::Outside(format!("mailto:{dest_url}"))),
        // Bilder werden nicht geladen: Sie fehlen ohne Netz, und der fremde
        // Server erführe, wer die Seite liest. Stattdessen steht da ein Link.
        Tag::Link { dest_url, .. } | Tag::Image { dest_url, .. } => {
            Target::parse(&dest_url).map_or(Kind::Plain, Kind::Link)
        }
        _ => Kind::Plain,
    }
}

/// Baut den Baum von oben nach unten auf, ohne sich selbst aufzurufen.
#[derive(Default)]
struct Tree {
    finished: Vec<Node>,
    open: Vec<(Kind, Vec<Node>)>,
    /// Offene Elemente jenseits von [`MAX_DEPTH`].
    too_deep: usize,
}

impl Tree {
    fn open(&mut self, kind: Kind) {
        if self.too_deep > 0 || self.open.len() == MAX_DEPTH {
            self.too_deep += 1;
            return;
        }
        // Ein Bild in einem Link wäre sonst ein Link im Link.
        let kind = match kind {
            Kind::Link(_) if self.is_inside_link() => Kind::Plain,
            kind => kind,
        };
        self.open.push((kind, Vec::new()));
    }

    fn close(&mut self) {
        if self.too_deep > 0 {
            self.too_deep -= 1;
        } else if let Some((kind, mut children)) = self.open.pop() {
            if children.is_empty()
                && let Kind::Link(Target::Outside(address)) = &kind
            {
                // Ein Link ohne Text wäre nicht zu sehen.
                children.push(Node::Text(address.clone()));
            }
            self.add(Node::Element(kind, children));
        }
    }

    fn add(&mut self, node: Node) {
        let siblings = match self.open.last_mut() {
            Some((_, children)) => children,
            None => &mut self.finished,
        };
        siblings.push(node);
    }

    /// Macht aus Adressen im Text Links.
    fn add_text(&mut self, text: &str) {
        let is_code = matches!(self.open.last(), Some((Kind::CodeBlock, _)));
        if is_code || self.is_inside_link() {
            self.add(Node::Text(text.to_owned()));
            return;
        }
        let mut rest = text;
        while let Some((before, address, after)) = find_address(rest) {
            if !before.is_empty() {
                self.add(Node::Text(before.to_owned()));
            }
            self.add(Node::Element(
                Kind::Link(Target::Outside(address.to_owned())),
                vec![Node::Text(address.to_owned())],
            ));
            rest = after;
        }
        if !rest.is_empty() {
            self.add(Node::Text(rest.to_owned()));
        }
    }

    fn is_inside_link(&self) -> bool {
        self.open
            .iter()
            .any(|(kind, _)| matches!(kind, Kind::Link(_)))
    }

    fn finish(mut self) -> Vec<Node> {
        while !self.open.is_empty() {
            self.close();
        }
        self.finished
    }
}

/// Teilt den Text an der ersten Adresse mit `https://` oder `http://`.
fn find_address(text: &str) -> Option<(&str, &str, &str)> {
    let mut searched = 0;
    loop {
        let start = searched + text[searched..].find("http")?;
        let scheme = ["https://", "http://"]
            .into_iter()
            .find(|scheme| text[start..].starts_with(scheme));
        let is_word_start = !text[..start].ends_with(char::is_alphanumeric);
        if let Some(scheme) = scheme.filter(|_| is_word_start) {
            let end = text[start..]
                .find(|character: char| character.is_whitespace() || "<>\"„“”".contains(character))
                .map_or(text.len(), |length| start + length);
            // Satzzeichen am Ende gehören zum Satz.
            let address = text[start..end].trim_end_matches(['.', ',', ';', ':', '!', '?', '\'']);
            // Eine Klammer nur, wenn sie nicht zur Adresse gehört.
            let address = if address.contains('(') {
                address
            } else {
                address.trim_end_matches([')', '.', ','])
            };
            if address.len() > scheme.len() {
                let end = start + address.len();
                return Some((&text[..start], address, &text[end..]));
            }
        }
        searched = start + "http".len();
    }
}

/// Markdown für einen Link auf eine Seite des Wikis.
///
/// Er enthält die Kennung und nicht den Titel als Ziel. Darum funktioniert er
/// nach dem Umbenennen weiter.
pub fn page_link(title: &str, id: Id) -> String {
    let mut text = String::new();
    for character in title.chars() {
        if r"\[]()*_`<>~|&!#".contains(character) {
            text.push('\\');
        }
        text.push(character);
    }
    format!("[{text}]({})", Route::WikiPage(id))
}

/// Alle Seiten des Wikis, auf die der Text verweist.
pub fn linked_pages(nodes: &[Node]) -> Vec<Id> {
    let mut found = Vec::new();
    visit(nodes, &mut |node| {
        if let Node::Element(Kind::Link(Target::App(Route::WikiPage(id))), _) = node {
            found.push(*id);
        }
    });
    found
}

/// Nur die Wörter, zum Suchen und für den Anfang in der Liste.
pub fn plain_text(nodes: &[Node]) -> String {
    let mut words = String::new();
    visit(nodes, &mut |node| match node {
        Node::Text(text) | Node::Code(text) => words.push_str(text),
        // Hier beginnt etwas Neues, sonst klebten zwei Wörter aneinander.
        Node::LineBreak
        | Node::Rule
        | Node::Element(
            Kind::Paragraph
            | Kind::Heading(_)
            | Kind::CodeBlock
            | Kind::Item
            | Kind::Quote
            | Kind::TableCell,
            _,
        ) => words.push(' '),
        Node::Element(..) => {}
    });
    words.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn visit(nodes: &[Node], action: &mut impl FnMut(&Node)) {
    for node in nodes {
        action(node);
        if let Node::Element(_, children) = node {
            visit(children, action);
        }
    }
}

#[component]
pub fn Markdown(#[prop(into)] text: String) -> impl IntoView {
    view! { <div class="markdown">{views(parse(&text))}</div> }
}

fn views(nodes: Vec<Node>) -> Vec<AnyView> {
    nodes.into_iter().map(view_of).collect()
}

fn view_of(node: Node) -> AnyView {
    let (kind, children) = match node {
        Node::Text(text) => return text.into_any(),
        Node::Code(text) => return view! { <code>{text}</code> }.into_any(),
        Node::LineBreak => return view! { <br /> }.into_any(),
        Node::Rule => return view! { <hr /> }.into_any(),
        Node::Element(kind, children) => (kind, views(children)),
    };
    match kind {
        Kind::Paragraph => view! { <p>{children}</p> }.into_any(),
        // Die oberste Überschrift ist schon der Titel der Seite.
        Kind::Heading(1) => view! { <h2>{children}</h2> }.into_any(),
        Kind::Heading(2) => view! { <h3>{children}</h3> }.into_any(),
        Kind::Heading(3) => view! { <h4>{children}</h4> }.into_any(),
        Kind::Heading(4) => view! { <h5>{children}</h5> }.into_any(),
        Kind::Heading(_) => view! { <h6>{children}</h6> }.into_any(),
        Kind::Quote => view! { <blockquote>{children}</blockquote> }.into_any(),
        Kind::CodeBlock => view! { <pre tabindex="0"><code>{children}</code></pre> }.into_any(),
        Kind::BulletList => view! { <ul>{children}</ul> }.into_any(),
        Kind::NumberedList(first) => {
            view! { <ol start=first.to_string()>{children}</ol> }.into_any()
        }
        Kind::Item => view! { <li>{children}</li> }.into_any(),
        // Der Rahmen lässt breite Tabellen auf dem Handy seitlich scrollen.
        Kind::Table => {
            view! { <div class="table" tabindex="0"><table>{children}</table></div> }.into_any()
        }
        Kind::TableHead => view! { <tr class="table-head">{children}</tr> }.into_any(),
        Kind::TableRow => view! { <tr>{children}</tr> }.into_any(),
        Kind::TableCell => view! { <td>{children}</td> }.into_any(),
        Kind::Emphasis => view! { <em>{children}</em> }.into_any(),
        Kind::Strong => view! { <strong>{children}</strong> }.into_any(),
        Kind::Strikethrough => view! { <s>{children}</s> }.into_any(),
        Kind::Link(Target::App(Route::WikiPage(id))) => page_link_view(id, children),
        Kind::Link(Target::App(route)) => {
            view! { <a href=route.to_string()>{children}</a> }.into_any()
        }
        Kind::Link(Target::Outside(address)) => view! {
            <a href=address target="_blank" rel="noopener noreferrer">{children}</a>
        }
        .into_any(),
        Kind::Plain => children.into_any(),
    }
}

/// Sagt dazu, wenn es die Seite nicht mehr gibt.
fn page_link_view(id: Id, children: Vec<AnyView>) -> AnyView {
    let state = app_state();
    let is_missing = Memo::new(move |_| !state.wiki.read().iter().any(|entry| entry.page.id == id));
    view! {
        <a href=Route::WikiPage(id).to_string()>{children}</a>
        <Show when=move || is_missing.get()>
            <span class="soft">" (Seite fehlt)"</span>
        </Show>
    }
    .into_any()
}

#[cfg(test)]
mod tests;
