use proptest::prelude::*;

use super::*;

fn text(text: &str) -> Node {
    Node::Text(text.to_owned())
}

fn paragraph(children: Vec<Node>) -> Node {
    Node::Element(Kind::Paragraph, children)
}

fn outside(address: &str, children: Vec<Node>) -> Node {
    Node::Element(Kind::Link(Target::Outside(address.to_owned())), children)
}

fn links(markdown: &str) -> Vec<Target> {
    let mut found = Vec::new();
    visit(&parse(markdown), &mut |node| {
        if let Node::Element(Kind::Link(target), _) = node {
            found.push(target.clone());
        }
    });
    found
}

fn depth(nodes: &[Node]) -> usize {
    let below = nodes.iter().map(|node| match node {
        Node::Element(_, children) => 1 + depth(children),
        _ => 1,
    });
    below.max().unwrap_or(0)
}

#[test]
fn common_markdown_is_understood() {
    let element = Node::Element;
    assert_eq!(
        parse("# Nebel\nErst **Fluid**,\ndann `an`.\n\n3. eins\n4. ~~zwei~~"),
        [
            element(Kind::Heading(1), vec![text("Nebel")]),
            paragraph(vec![
                text("Erst "),
                element(Kind::Strong, vec![text("Fluid")]),
                text(","),
                Node::LineBreak,
                text("dann "),
                Node::Code("an".to_owned()),
                text("."),
            ]),
            element(
                Kind::NumberedList(3),
                vec![
                    element(Kind::Item, vec![text("eins")]),
                    element(
                        Kind::Item,
                        vec![element(Kind::Strikethrough, vec![text("zwei")])]
                    ),
                ]
            ),
        ]
    );
    let cell = |content| element(Kind::TableCell, vec![text(content)]);
    assert_eq!(
        parse("| A | B |\n|---|---|\n| 1 | 2 |"),
        [element(
            Kind::Table,
            vec![
                element(Kind::TableHead, vec![cell("A"), cell("B")]),
                element(Kind::TableRow, vec![cell("1"), cell("2")]),
            ]
        )]
    );
}

#[test]
fn html_stays_visible_text() {
    assert_eq!(
        parse("a <b onclick=\"x()\">b</b>"),
        [paragraph(vec![
            text("a "),
            text("<b onclick=\"x()\">"),
            text("b"),
            text("</b>"),
        ])]
    );
    let script = "<script>alert(1)</script>";
    assert_eq!(parse(script), [paragraph(vec![text(script)])]);
}

#[test]
fn only_safe_addresses_become_links() {
    for unsafe_address in [
        "javascript:alert(1)",
        "JavaScript:alert(1)",
        "&#106;avascript:alert(1)",
        "data:text/html,x",
        "vbscript:x",
        "file:///etc/passwd",
        "//example.com",
        "seite.html",
        "#/gibt-es-nicht",
        "#oben",
    ] {
        for markdown in [
            format!("[x]({unsafe_address})"),
            format!("![x]({unsafe_address})"),
            format!("[x]\n\n[x]: {unsafe_address}"),
        ] {
            assert_eq!(links(&markdown), [], "{markdown}");
        }
    }
    for address in [
        "https://example.com/a?b=c",
        "HTTP://example.com",
        "mailto:a@example.com",
        "tel:+4930123",
    ] {
        assert_eq!(
            links(&format!("[x]({address})")),
            [Target::Outside(address.to_owned())]
        );
    }
    assert_eq!(links("[x](#/material)"), [Target::App(Route::Stock)]);
    assert_eq!(
        links("<a@example.com>"),
        [Target::Outside("mailto:a@example.com".to_owned())]
    );
}

#[test]
fn addresses_in_text_become_links() {
    for (markdown, expected) in [
        (
            "Siehe https://example.com/a_b_c.",
            "https://example.com/a_b_c",
        ),
        ("(http://example.com)", "http://example.com"),
        ("https://example.com/a_(b)", "https://example.com/a_(b)"),
        ("„https://example.com/ä“", "https://example.com/ä"),
        ("http und https://example.com", "https://example.com"),
    ] {
        assert_eq!(
            links(markdown),
            [Target::Outside(expected.to_owned())],
            "{markdown}"
        );
    }
    for no_link in [
        "https://",
        "xhttps://example.com",
        "`https://example.com`",
        "    https://example.com",
    ] {
        assert_eq!(links(no_link), [], "{no_link}");
    }
    // Der Text bleibt vollständig.
    assert_eq!(
        parse("a https://example.com, b"),
        [paragraph(vec![
            text("a "),
            outside("https://example.com", vec![text("https://example.com")]),
            text(", b"),
        ])]
    );
}

#[test]
fn images_become_links_and_never_nest_in_one() {
    let address = "https://example.com/bild.png";
    assert_eq!(
        parse(&format!("![Aufbau]({address})")),
        [paragraph(vec![outside(address, vec![text("Aufbau")])])]
    );
    assert_eq!(
        parse(&format!("![]({address})")),
        [paragraph(vec![outside(address, vec![text(address)])])]
    );
    assert_eq!(
        links(&format!("[![Aufbau]({address})](https://example.com)")),
        [Target::Outside("https://example.com".to_owned())]
    );
}

#[test]
fn deep_nesting_is_cut_but_keeps_the_text() {
    let quotes = format!("{}tief", ">".repeat(20_000));
    let lists: String = (0..300)
        .map(|level| format!("{}- {level}\n", "  ".repeat(level)))
        .collect();
    for (markdown, word) in [(quotes, "tief"), (lists, "299")] {
        let nodes = parse(&markdown);
        assert!(depth(&nodes) <= MAX_DEPTH + 1);
        assert!(plain_text(&nodes).contains(word));
    }
}

#[test]
fn plain_text_has_words_but_no_targets() {
    let markdown = format!(
        "# Nebel\n- eins\n- **zw**ei\n\n{}",
        page_link("Fluid", Id::from_u128(7))
    );
    let nodes = parse(&markdown);
    assert_eq!(plain_text(&nodes), "Nebel eins zwei Fluid");
    assert_eq!(linked_pages(&nodes), [Id::from_u128(7)]);
}

proptest! {
    /// Jeder Titel lässt sich verlinken, egal welche Zeichen darin stehen.
    #[test]
    fn page_link_leads_to_the_page(title in r"[a-zäß0-9 \[\]()*_`<>~|&!#:;/.\\-]{1,30}", id: u128) {
        let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
        prop_assume!(!title.is_empty());
        let id = Id::from_u128(id);
        let nodes = parse(&format!("Siehe {} dort", page_link(&title, id)));
        prop_assert_eq!(linked_pages(&nodes), [id]);
        prop_assert_eq!(plain_text(&nodes), format!("Siehe {title} dort"));
    }

    /// Kein Text führt zum Absturz, zu tiefer Verschachtelung oder zu einer
    /// unerlaubten Adresse.
    #[test]
    fn any_text_is_safe(markdown in r"([\[\](){}<>*_`~|&!#:./\\\n >+-]|javascript:|https?://|#/wiki/|<script>|[a-c0-9]){0,60}") {
        let nodes = parse(&markdown);
        prop_assert!(depth(&nodes) <= MAX_DEPTH + 1);
        for target in links(&markdown) {
            if let Target::Outside(address) = target {
                let allowed = ["https:", "http:", "mailto:", "tel:"];
                prop_assert!(allowed.iter().any(|start| address.starts_with(start)), "{address}");
            }
        }
    }
}
