//! Kabelverbindungen aus MVR. Alle Dateien sind hier selbst erstellt.
use planner_core::{dmx, import::*, model::*};
use std::io::{Cursor, Write};

fn zip(files: &[(&str, &[u8])]) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(Cursor::new(vec![]));
    for (n, d) in files {
        z.start_file(*n, zip::write::SimpleFileOptions::default())
            .unwrap();
        z.write_all(d).unwrap();
    }
    z.finish().unwrap().into_inner()
}
/// GDTF-Datei mit Anschlüssen (Name, Signal, Art) und so vielen DMX-Kanälen.
fn gdtf_file(name: &str, plugs: &[(&str, &str, &str)], channels: u32) -> Vec<u8> {
    let plugs: String = plugs
        .iter()
        .map(|(n, s, c)| {
            format!(r#"<WiringObject Name="{n}" SignalType="{s}" ComponentType="{c}"/>"#)
        })
        .collect();
    let channels = if channels > 0 {
        format!(r#"<DMXChannel Geometry="Base" Offset="{channels}"/>"#)
    } else {
        String::new()
    };
    let xml = format!(
        r#"<GDTF><FixtureType Name="{name}"><Geometries><Geometry Name="Base">{plugs}</Geometry></Geometries><DMXModes><DMXMode Name="M" Geometry="Base"><DMXChannels>{channels}</DMXChannels></DMXMode></DMXModes></FixtureType></GDTF>"#
    );
    zip(&[("description.xml", xml.as_bytes())])
}
fn link(own: &str, other: &str, to: &str) -> String {
    format!(r#"<Connection own="{own}" other="{other}" toObject="{to}"/>"#)
}
/// DMX vom Ausgang dieses Geräts zum Eingang des nächsten.
fn next(to: &str) -> String {
    link("Base.Out", "Base.In", to)
}
fn spot(id: &str, address: &str, links: &str) -> String {
    format!(
        r#"<Fixture uuid="{id}" name="{id}"><GDTFSpec>spot</GDTFSpec><GDTFMode>M</GDTFMode><Addresses><Address break="0">{address}</Address></Addresses><Connections>{links}</Connections></Fixture>"#
    )
}
fn node(id: &str, links: &str) -> String {
    format!(
        r#"<SceneObject uuid="{id}" name="{id}"><Matrix>{{1,0,0}}{{0,1,0}}{{0,0,1}}{{2000,0,0}}</Matrix><GDTFSpec>node</GDTFSpec><GDTFMode>M</GDTFMode><Connections>{links}</Connections></SceneObject>"#
    )
}
fn file(body: &str) -> Vec<u8> {
    let xml = format!(
        "<GeneralSceneDescription><Scene><Layers><Layer><ChildList>{body}</ChildList></Layer></Layers></Scene></GeneralSceneDescription>"
    );
    let spot = gdtf_file(
        "Spot",
        &[
            ("In", "DMX512", "Input"),
            ("Out", "DMX512", "Output"),
            ("Loose", "DMX512", ""),
            ("PowerIn", "Power", "Input"),
            ("PowerOut", "Power", "Output"),
            ("Net", "Protocol", "NetworkInOut"),
        ],
        10,
    );
    let node = gdtf_file(
        "Node",
        &[
            ("In", "DMX512", "Input"),
            ("A", "DMX512", "Output"),
            ("B", "DMX512", "Output"),
        ],
        0,
    );
    zip(&[
        ("GeneralSceneDescription.xml", xml.as_bytes()),
        ("spot.gdtf", &spot),
        ("node.gdtf", &node),
    ])
}
fn import(body: &[String]) -> Import {
    import_mvr(&file(&body.concat())).unwrap()
}
fn reasons(r: &Import) -> Vec<&str> {
    r.skipped_connections
        .iter()
        .map(|s| s.reason.as_str())
        .collect()
}

#[test]
fn kette_ab_node() {
    // Reihenfolge in der Datei absichtlich anders als die Verkabelung
    let r = import(&[
        spot("c", "1.21", ""),
        spot("a", "1.1", &next("B")),
        spot("b", "1.11", &next("c")),
        node("n", &link("Base.B", "Base.In", "a")),
    ]);
    assert_eq!(r.skipped_connections, []);
    assert_eq!(r.nodes.len(), 1);
    assert_eq!((r.nodes[0].name.as_str(), r.nodes[0].x), ("n", 2.0));
    assert_eq!(r.nodes[0].ports, [None, None]);
    // Dieselbe Kennung wie in der Datei, damit man den Node beim nächsten Laden wiedererkennt.
    assert_eq!(r.nodes[0].id, "n");
    let [l] = r.lines.as_slice() else {
        panic!("{:?}", r.lines)
    };
    assert_eq!(l.fixtures, ["a", "b", "c"]);
    assert_eq!((l.port, l.universe, l.locked), (1, 1, true));
    assert_eq!(l.node, r.nodes[0].id);
    // Im Projekt ist damit alles verkabelt, und der Vorschlag lässt die Linie stehen.
    let mut p = Project {
        types: r.types,
        fixtures: r.fixtures,
        nodes: r.nodes,
        lines: r.lines.clone(),
        ..Default::default()
    };
    let d = dmx::evaluate(&p);
    assert!(d.issues.is_empty(), "{:?}", d.issues);
    dmx::suggest(&mut p);
    assert_eq!(p.lines, r.lines);
}
#[test]
fn kette_ohne_node_wird_gemeldet() {
    let r = import(&[spot("a", "1.1", &next("b")), spot("b", "1.11", "")]);
    assert_eq!(r.lines.len(), 1);
    assert_eq!(r.lines[0].node, "");
    assert_eq!(r.lines[0].fixtures, ["a", "b"]);
    assert!(
        r.notes
            .iter()
            .any(|n| n.contains("ohne eingezeichneten Node"))
    );
}
#[test]
fn doppelt_genannt_und_vom_eingang_aus() {
    // a nennt das Kabel vom Ausgang aus, b dasselbe vom Eingang aus, einmal nur mit dem Namen des Anschlusses.
    let r = import(&[
        spot("a", "1.1", &next("b")),
        spot("b", "1.11", &link("In", "Out", "a")),
    ]);
    assert_eq!(r.skipped_connections, []);
    assert_eq!(r.lines[0].fixtures, ["a", "b"]);
    let r = import(&[
        spot("a", "1.1", ""),
        spot("b", "1.11", &link("Base.In", "Base.Out", "a")),
    ]);
    assert_eq!(r.lines[0].fixtures, ["a", "b"]);
}
#[test]
fn schleife() {
    let r = import(&[
        spot("a", "1.1", &next("b")),
        spot("b", "1.11", &next("c")),
        spot("c", "1.21", &next("a")),
        spot("d", "1.31", &next("e")),
        spot("e", "1.41", ""),
        spot("f", "1.51", &next("f")),
    ]);
    assert_eq!(r.lines.len(), 1); // Die zweite Kette ist davon nicht betroffen.
    assert_eq!(r.lines[0].fixtures, ["d", "e"]);
    let mut v = reasons(&r);
    v.sort();
    assert_eq!(v[..3], ["Kabel bilden eine Schleife"; 3]);
    assert_eq!(v[3], "verbindet ein Gerät mit sich selbst");
}
#[test]
fn zielgeraet_fehlt_oder_ist_doppelt() {
    let r = import(&[
        spot("a", "1.1", &(next("weg") + &next(""))),
        spot("b", "1.11", &next("c")),
        spot("c", "1.21", ""),
        spot("c", "1.31", ""),
    ]);
    assert!(r.lines.is_empty());
    assert_eq!(
        reasons(&r),
        [
            "Zielgerät fehlt in der Datei",
            "Zielgerät fehlt in der Datei",
            "Kennung des Ziels ist mehrfach vergeben"
        ]
    );
    let s = &r.skipped_connections[0];
    assert_eq!((s.from.as_str(), s.to.as_str()), ("a", "weg"));
    assert!(
        r.notes.contains(
            &"Kabelverbindungen nicht übernommen: 2, Zielgerät fehlt in der Datei".into()
        )
    );
}
#[test]
fn ohne_verbindungen() {
    let r = import(&[spot("a", "1.1", ""), node("n", "")]);
    assert_eq!(r.fixtures.len(), 1);
    assert!(r.lines.is_empty() && r.nodes.is_empty() && r.skipped_connections.is_empty());
    assert!(!r.notes.iter().any(|n| n.contains("Kabel")));
}
#[test]
fn verzweigung() {
    let twice = [
        spot("a", "1.1", &(next("b") + &next("c"))),
        spot("b", "1.11", ""),
        spot("c", "1.21", ""),
    ];
    let port = [
        node(
            "n",
            &(link("Base.A", "Base.In", "a") + &link("Base.A", "Base.In", "b")),
        ),
        spot("a", "1.1", ""),
        spot("b", "1.11", ""),
    ];
    let two_in = [
        spot("a", "1.1", &next("c")),
        spot("b", "1.11", &next("c")),
        spot("c", "1.21", ""),
    ];
    for body in [&twice, &port, &two_in] {
        let r = import(body);
        assert!(r.lines.is_empty() && r.nodes.is_empty());
        assert_eq!(reasons(&r).len(), 2);
        assert!(reasons(&r).iter().all(|s| s.starts_with("Kette verzweigt")));
    }
    // Zwei Ausgänge eines Nodes sind keine Verzweigung.
    let r = import(&[
        node(
            "n",
            &(link("Base.A", "Base.In", "a") + &link("Base.B", "Base.In", "b")),
        ),
        spot("a", "1.1", ""),
        spot("b", "2.1", ""),
    ]);
    assert_eq!((r.nodes.len(), r.lines.len()), (1, 2));
    assert_eq!((r.lines[0].port, r.lines[0].universe), (0, 1));
    assert_eq!((r.lines[1].port, r.lines[1].universe), (1, 2));
}
#[test]
fn universum_nicht_eindeutig() {
    let r = import(&[spot("a", "1.1", &next("b")), spot("b", "2.1", "")]);
    assert_eq!(
        reasons(&r),
        ["Geräte der Kette haben kein gemeinsames Universum"]
    );
    let r = import(&[spot("a", "0", &next("b")), spot("b", "0", "")]);
    assert_eq!(
        reasons(&r),
        ["Geräte haben keine DMX-Adresse, das Universum ist unbekannt"]
    );
    // Ein einzelnes Gerät ohne Adresse ändert am Universum der Kette nichts.
    let r = import(&[spot("a", "3.1", &next("b")), spot("b", "0", "")]);
    assert_eq!(r.lines[0].universe, 3);
}
#[test]
fn kein_dmx_oder_nicht_erkennbar() {
    let to = |own: &str, other: &str| {
        let r = import(&[
            spot("a", "1.1", &link(own, other, "b")),
            spot("b", "1.11", ""),
        ]);
        assert!(r.lines.is_empty());
        reasons(&r).concat()
    };
    assert_eq!(
        to("Base.PowerOut", "Base.PowerIn"),
        "Stromkabel werden nicht übernommen"
    );
    assert_eq!(to("Base.Net", "Base.Net"), "kein DMX, sondern Protocol");
    assert_eq!(
        to("Base.Unbekannt", ""),
        "Signalart steht nicht in der GDTF-Datei"
    );
    assert_eq!(to("Base.Out", "Base.Out"), "verbindet zwei Ausgänge");
    assert_eq!(to("Base.In", "Base.In"), "verbindet zwei Eingänge");
    assert_eq!(
        to("Base.Loose", "Base.Loose"),
        "Ein- und Ausgang sind nicht zu unterscheiden"
    );
    // Ein Kabel in den Eingang eines Splitters ist keine Linie zu einem Gerät.
    let r = import(&[
        spot("a", "1.1", &next("n")),
        node("n", &link("Base.A", "Base.In", "b")),
        spot("b", "1.11", ""),
    ]);
    assert_eq!(r.lines.len(), 1);
    assert_eq!(r.lines[0].fixtures, ["b"]);
    assert!(reasons(&r)[0].starts_with("führt zu einem Gerät ohne DMX-Kanäle"));
}
#[test]
fn beschaedigte_datei_stuerzt_nicht_ab() {
    let good = file(
        &[
            spot("a", "1.1", &next("b")),
            spot("b", "1.11", &next("c")),
            spot("c", "1.21", ""),
        ]
        .concat(),
    );
    for n in 0..good.len() {
        if let Err(e) = import_mvr(&good[..n]) {
            assert!(!e.is_empty());
        }
        let mut b = good.clone();
        b[n] ^= 0x5a;
        let _ = import_mvr(&b);
    }
    let e = import_mvr(&good[..good.len() / 2]).unwrap_err();
    assert_eq!(e, "Die Datei ist kein lesbares ZIP-Archiv");
    // Verbindungen ohne Attribute
    let r = import(&[spot("a", "1.1", "<Connection/>")]);
    assert_eq!(reasons(&r), ["Zielgerät fehlt in der Datei"]);
}
#[test]
fn lange_kette() {
    let n = 3000;
    let body: String = (0..n)
        .map(|i| spot(&format!("f{i}"), "1.1", &next(&format!("f{}", i + 1))))
        .collect();
    let r = import_mvr(&file(&body)).unwrap();
    assert_eq!(r.lines[0].fixtures.len(), n);
    assert_eq!(reasons(&r), ["Zielgerät fehlt in der Datei"]);
}
