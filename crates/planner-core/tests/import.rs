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
const PIXEL: &str = r#"<?xml version="1.0"?><GDTF DataVersion="1.2"><FixtureType Name="Bar" Manufacturer="Acme"><Geometries>
<Geometry Name="Pixel"><Beam Name="Lens" PowerConsumption="10"/></Geometry>
<Geometry Name="Body"><GeometryReference Name="P1" Geometry="Pixel"><Break DMXOffset="1" DMXBreak="2"/></GeometryReference><GeometryReference Name="P2" Geometry="Pixel"><Break DMXOffset="4" DMXBreak="2"/></GeometryReference><GeometryReference Name="P3" Geometry="Pixel"><Break DMXOffset="7" DMXBreak="2"/></GeometryReference>
WIRING</Geometry></Geometries><DMXModes><DMXMode Name="A" Geometry="Body"><DMXChannels>
<DMXChannel Geometry="Body" Offset="1,2"/><DMXChannel Geometry="Body" Offset="None"/><DMXChannel Geometry="Body" Offset=""/>
<DMXChannel DMXBreak="Overwrite" Geometry="Lens" Offset="1"/><DMXChannel DMXBreak="Overwrite" Geometry="Lens" Offset="2"/><DMXChannel DMXBreak="Overwrite" Geometry="Lens" Offset="3"/>
</DMXChannels></DMXMode></DMXModes></FixtureType></GDTF>"#;

#[test]
fn geometriereferenzen_und_overwrite() {
    let g = gdtf_xml(&PIXEL.replace("WIRING", "")).unwrap();
    let m = &g.modes[0];
    assert_eq!(
        m.breaks.iter().map(|(a, b)| (*a, *b)).collect::<Vec<_>>(),
        [(1, 2), (2, 9)]
    );
    assert_eq!(m.watts, Some(30.0));
    assert_eq!(m.watts_source, "gdtf-lampe");
}
#[test]
fn verbraucher_schlaegt_lichtquelle() {
    let g = gdtf_xml(&PIXEL.replace("WIRING", r#"<WiringObject Name="In" ComponentType="Consumer" ElectricalPayLoad="120.5" CosPhi="0.95"/><WiringObject Name="Out" ComponentType="Output"/>"#)).unwrap();
    assert_eq!(
        (
            g.modes[0].watts,
            g.modes[0].cos_phi,
            g.modes[0].watts_source.as_str()
        ),
        (Some(120.5), Some(0.95), "gdtf")
    );
}
#[test]
fn vorgabewert_1000_watt_wird_nicht_erfunden() {
    let g = gdtf_xml(
        &PIXEL
            .replace("WIRING", "")
            .replace(r#" PowerConsumption="10""#, ""),
    )
    .unwrap();
    assert_eq!(g.modes[0].watts, None);
}
#[test]
fn alte_schreibweise_coarse_fine() {
    let g = gdtf_xml(r#"<GDTF><FixtureType Name="Alt"><DMXModes><DMXMode Name="M"><DMXChannels><DMXChannel DMXBreak="1" Coarse="3" Fine="4"/></DMXChannels></DMXMode></DMXModes></FixtureType></GDTF>"#).unwrap();
    assert_eq!(g.modes[0].breaks[&1], 4);
}
#[test]
fn ringverweis_endet() {
    let g = gdtf_xml(r#"<GDTF><FixtureType Name="R"><Geometries><Geometry Name="A"><GeometryReference Name="r" Geometry="A"/><GeometryReference Name="s" Geometry="A"/></Geometry></Geometries><DMXModes><DMXMode Name="M" Geometry="A"><DMXChannels><DMXChannel Geometry="A" Offset="5"/></DMXChannels></DMXMode></DMXModes></FixtureType></GDTF>"#).unwrap();
    assert_eq!(g.modes[0].breaks[&1], 5);
}
fn mvr(body: &str, extra: &[(&str, &[u8])]) -> Vec<u8> {
    let x = format!(
        r#"<?xml version="1.0"?><GeneralSceneDescription verMajor="1" verMinor="6"><Scene><Layers><Layer name="L">{body}</Layer></Layers></Scene></GeneralSceneDescription>"#
    );
    let mut f: Vec<(&str, &[u8])> = vec![("GeneralSceneDescription.xml", x.as_bytes())];
    f.extend(extra);
    zip(&f)
}
#[test]
fn gruppen_matrizen_und_breaks() {
    let gd = zip(&[("description.xml", PIXEL.replace("WIRING", "").as_bytes())]);
    // Gruppe um 90° um Z gedreht und verschoben: lokal (1000,0,0) landet bei (5000,3000,6000).
    let b = mvr(
        r#"<Matrix>{1,0,0}{0,1,0}{0,0,1}{0,0,1000}</Matrix><ChildList><GroupObject uuid="g"><Matrix>{0,1,0}{-1,0,0}{0,0,1}{5000,2000,5000}</Matrix><ChildList>
      <Fixture uuid="A" name="Bar 1"><Matrix>{1,0,0}{0,1,0}{0,0,1}{1000,0,0}</Matrix><GDTFSpec>acme@bar</GDTFSpec><GDTFMode>A</GDTFMode><FixtureID>101</FixtureID><Addresses><Address break="0">1.5</Address><Address break="1">520</Address></Addresses></Fixture>
      <Fixture uuid="B" multipatch="A"><GDTFSpec>acme@bar.gdtf</GDTFSpec><GDTFMode>A</GDTFMode><Addresses><Address break="1">5</Address><Address break="2">2.8</Address></Addresses></Fixture>
    </ChildList></GroupObject><Truss uuid="t"><GDTFSpec>x</GDTFSpec></Truss></ChildList>"#,
        &[("Acme@Bar.gdtf", &gd)],
    );
    let r = import_mvr(&b).unwrap();
    assert_eq!(r.fixtures.len(), 2);
    let f = &r.fixtures[0];
    assert_eq!((f.x, f.y, f.z), (5.0, 3.0, 6.0));
    assert_eq!(f.fid, "101");
    let want = vec![
        Some(Patch {
            universe: 1,
            address: 5,
        }),
        Some(Patch {
            universe: 2,
            address: 8,
        }),
    ];
    assert_eq!(f.patch, want);
    assert_eq!(r.fixtures[1].patch, want); // Break ab 0 und ab 1
    assert!(r.fixtures.iter().all(|f| f.shared_address));
    assert_eq!(r.types[0].channels, [2, 9]);
}
#[test]
fn fehlende_gdtf_wird_gemeldet() {
    let r = import_mvr(&mvr(r#"<ChildList><Fixture uuid="A" name="X"><GDTFSpec>Fehlt@Hier.gdtf</GDTFSpec><GDTFMode>1</GDTFMode><Addresses><Address>0</Address></Addresses></Fixture></ChildList>"#, &[])).unwrap();
    assert_eq!(r.fixtures[0].patch, [None]);
    assert_eq!(r.types[0].watts, None);
    assert!(r.types[0].channels.is_empty());
    assert!(r.notes.iter().any(|n| n.contains("Fehlt@Hier")));
}
#[test]
fn doppelte_oder_fehlende_uuid() {
    let r = import_mvr(&mvr(r#"<ChildList><Fixture uuid="A" name="X"/><Fixture uuid="A" name="Y"/><Fixture name="Z"/></ChildList>"#, &[])).unwrap();
    let ids: std::collections::BTreeSet<_> = r.fixtures.iter().map(|f| &f.id).collect();
    assert_eq!(ids.len(), 3);
}
#[test]
fn kaputte_dateien_melden_fehler() {
    for b in [
        &b""[..],
        b"kein zip",
        &zip(&[("x.txt", b"x")]),
        &zip(&[("GeneralSceneDescription.xml", b"<a><b></a>")]),
        &zip(&[("GeneralSceneDescription.xml", b"<a/>")]),
    ] {
        assert!(import_mvr(b).is_err());
    }
    assert!(import_gdtf(&zip(&[("description.xml", b"<GDTF/>")])).is_err());
    // Abgeschnitten oder an einer Stelle verfälscht: Fehler oder Ergebnis, aber kein Absturz.
    let d = nach_art_blender();
    for n in 0..d.len() {
        let _ = import_mvr(&d[..n]);
        let mut x = d.clone();
        x[n] ^= 0xff;
        let _ = import_mvr(&x);
    }
}

// Die folgenden Dateien sind selbst erstellt. Sie bilden nach, wie verschiedene Programme MVR schreiben.

/// Vier Adresseinträge mit 0, leere Kennung "0" und nur die Leistung der Lichtquelle.
fn nach_art_blender() -> Vec<u8> {
    let gd = zip(&[(
        "description.xml",
        br#"<GDTF DataVersion="1.2"><FixtureType Name="Test PAR" LongName="Test PAR" Manufacturer="Beispiel"><Geometries><Geometry Name="Body"><Beam Name="Beam" PowerConsumption="216"/></Geometry></Geometries><DMXModes><DMXMode Name="Default" Geometry="Body"><DMXChannels><DMXChannel DMXBreak="1" Geometry="Beam" Offset="1"/><DMXChannel DMXBreak="1" Geometry="Beam" Offset="5"/></DMXChannels></DMXMode></DMXModes></FixtureType></GDTF>"#,
    )]);
    mvr(
        r#"<ChildList><Fixture name="Test PAR" uuid="CC000000-0000-0000-0000-000000000001"><Matrix>{1.000000,0.000000,0.000000}{0.000000,1.000000,0.000000}{0.000000,0.000000,1.000000}{5000.000000,5000.000000,5000.000000}</Matrix><GDTFSpec>Test PAR.gdtf</GDTFSpec><GDTFMode>Default</GDTFMode><Addresses><Address break="0">0</Address><Address break="1">0</Address><Address break="2">0</Address><Address break="3">0</Address></Addresses><FixtureID>0</FixtureID><CustomId>0</CustomId></Fixture></ChildList>"#,
        &[("Test PAR.gdtf", &gd)],
    )
}
#[test]
fn nur_lichtquelle_und_adresse_null() {
    let r = import_mvr(&nach_art_blender()).unwrap();
    assert_eq!(r.fixtures.len(), 1);
    let (t, f) = (&r.types[0], &r.fixtures[0]);
    assert_eq!(
        (t.watts, t.watts_source.as_str()),
        (Some(216.0), "gdtf-lampe")
    );
    assert_eq!(t.channels, [5]);
    assert_eq!(
        (f.patch.as_slice(), f.x, f.fid.as_str()),
        (&[None][..], 5.0, "")
    );
    assert!(r.notes.iter().any(|n| n.contains("Lichtquelle")));
}

/// Viele Geräte mit durchgezählten Adressen, Exponentenschreibweise und Klammern im Modusnamen.
#[test]
fn grosser_plan_laesst_sich_ganz_verkabeln() {
    let gd = zip(&[(
        "description.xml",
        br#"<GDTF DataVersion="1.1"><FixtureType Name="Spot" Manufacturer="Beispiel"><DMXModes><DMXMode Name="Standard [Color Mixing=Cmy]"><DMXChannels><DMXChannel DMXBreak="1" Offset="29,30"/></DMXChannels></DMXMode></DMXModes></FixtureType></GDTF>"#,
    )]);
    let mut body = String::from("<ChildList>");
    for i in 0..76u32 {
        // 17 Geräte zu 30 Kanälen je Universum, ab Universum 2
        let address = 513 + i / 17 * 512 + i % 17 * 30;
        body += &format!(
            r#"<Fixture uuid="u{i}" name="Spot {i}"><Matrix>{{8.5e-08,-1.5e-07,1.00000036}}{{1.4e-08,1,1.5e-07}}{{-1.00000095,1.4e-08,8.5e-08}}{{{}.87305,-890.867859,5565.0166}}</Matrix><GDTFSpec>Beispiel@Spot@r1.gdtf</GDTFSpec><GDTFMode>Standard [Color Mixing=Cmy]</GDTFMode><FixtureID>{}</FixtureID><Addresses><Address break="0">{address}</Address></Addresses></Fixture>"#,
            i as i32 * 500 - 6670,
            i + 11
        );
    }
    body += "</ChildList>";
    let r = import_mvr(&mvr(&body, &[("Beispiel@Spot@r1.gdtf", &gd)])).unwrap();
    assert_eq!((r.fixtures.len(), r.types.len()), (76, 1));
    assert_eq!(
        (r.types[0].watts, r.types[0].channels.as_slice()),
        (None, &[30][..])
    );
    let f = r.fixtures.iter().find(|f| f.fid == "11").unwrap();
    assert_eq!(
        f.patch,
        [Some(Patch {
            universe: 2,
            address: 1
        })]
    );
    assert_eq!((f.x, f.y, f.z), (-6.671, -0.891, 5.565));

    let mut p = Project {
        types: r.types,
        fixtures: r.fixtures,
        ..Default::default()
    };
    p.nodes.push(Node {
        id: "n".into(),
        ports: vec![None; 16],
        ..Default::default()
    });
    assert!(!dmx::evaluate(&p).unwired.is_empty());
    dmx::suggest(&mut p);
    let d = dmx::evaluate(&p);
    assert!(d.unwired.is_empty());
    assert!(
        !d.issues.iter().any(|i| i.severity == Severity::Error),
        "{:?}",
        d.issues
    );
}

/// Dateiname ohne Endung, leere Gerätenummer und Objekte ohne DMX dazwischen.
#[test]
fn gdtf_ohne_endung_und_objekte_ohne_dmx() {
    let gd = zip(&[("description.xml", PIXEL.replace("WIRING", "").as_bytes())]);
    let r = import_mvr(&mvr(
        r#"<ChildList><SceneObject uuid="s" name="Podest"><Matrix>{1,0,0}{0,1,0}{0,0,1}{0,0,0}</Matrix></SceneObject><Truss uuid="t" name="Traverse"><ChildList><Fixture uuid="f" name="Pendel"><GDTFSpec>Custom@Pendel 44deg</GDTFSpec><GDTFMode>A</GDTFMode><Addresses><Address break="0">0</Address></Addresses><FixtureID></FixtureID></Fixture></ChildList></Truss></ChildList>"#,
        &[("Custom@Pendel 44deg.gdtf", &gd)],
    ))
    .unwrap();
    assert_eq!(r.fixtures.len(), 1);
    assert_eq!(
        (r.fixtures[0].name.as_str(), r.fixtures[0].fid.as_str()),
        ("Pendel", "")
    );
    assert_eq!(r.types[0].channels, [2, 9]);
    assert!(
        !r.notes.iter().any(|n| n.contains("fehlt")),
        "{:?}",
        r.notes
    );
}

#[test]
fn uebergrosse_adresse_zaehlt_als_ungueltig() {
    let xml = PIXEL.replace("WIRING", "");
    let ohne = gdtf_xml(&xml.replace(r#"DMXOffset="7""#, r#"DMXOffset="abc""#)).unwrap();
    for v in ["4294967295.1", "8388608.512", "8388609.1"] {
        let g = gdtf_xml(&xml.replace(r#"DMXOffset="7""#, &format!(r#"DMXOffset="{v}""#))).unwrap();
        assert_eq!(g.modes[0].breaks, ohne.modes[0].breaks, "{v}");
    }
    // Größte Adresse, die noch in u32 passt
    let g = gdtf_xml(&xml.replace(r#"DMXOffset="7""#, r#"DMXOffset="8388608.511""#)).unwrap();
    assert_eq!(g.modes[0].breaks[&2], u32::MAX);
}

#[test]
fn unvollstaendige_geometrie_ergibt_keine_teilsumme() {
    // Tief verschachtelt: Die zweite Lampe liegt hinter der Grenze.
    let tief = |n: usize| {
        format!(
            r#"<GDTF><FixtureType Name="Tief"><Geometries><Geometry Name="A"><Beam Name="L1" PowerConsumption="10"/>{}<Beam Name="L2" PowerConsumption="500"/>{}</Geometry></Geometries><DMXModes><DMXMode Name="M" Geometry="A"><DMXChannels><DMXChannel Geometry="A" Offset="5"/></DMXChannels></DMXMode></DMXModes></FixtureType></GDTF>"#,
            r#"<Geometry Name="G">"#.repeat(n),
            "</Geometry>".repeat(n)
        )
    };
    let paket = |n| zip(&[("description.xml", tief(n).as_bytes())]);
    let gut = import_gdtf(&paket(39)).unwrap();
    assert_eq!(gut.types[0].watts, Some(510.0));
    assert!(!gut.notes.iter().any(|n| n.contains("verschachtelt")));

    let zu_tief = import_gdtf(&paket(40)).unwrap();
    assert_eq!(zu_tief.types[0].watts, None);
    assert!(zu_tief.notes.iter().any(|n| n.contains("verschachtelt")));

    let gd = paket(40);
    let plan = mvr(
        r#"<ChildList><Fixture uuid="A" name="X"><GDTFSpec>Tief</GDTFSpec><GDTFMode>M</GDTFMode></Fixture></ChildList>"#,
        &[("Tief.gdtf", &gd)],
    );
    let r = import_mvr(&plan).unwrap();
    assert_eq!(r.types[0].watts, None);
    assert!(r.notes.iter().any(|n| n.contains("verschachtelt")));
}

/// Gerät mit solchen Lichtquellen, wie sie viele Programme aus der Bibliothek exportieren.
fn lamps(beams: &str) -> Mode {
    gdtf_xml(&format!(
        r#"<GDTF><FixtureType Name="Test"><Geometries><Geometry Name="Body">{beams}</Geometry></Geometries><DMXModes><DMXMode Name="M" Geometry="Body"/></DMXModes></FixtureType></GDTF>"#
    ))
    .unwrap()
    .modes
    .remove(0)
}
#[test]
fn ausgeschriebener_vorgabewert_zaehlt_nicht_als_angabe() {
    let default = r#"<Beam Name="A" LampType="Discharge" PowerConsumption="1000.000000"/>"#;
    let real = r#"<Beam Name="B" LampType="LED" PowerConsumption="40"/>"#;
    let two = format!("{default}{default}");
    let mixed = format!("{default}{real}");
    for beams in [default, &two, &mixed] {
        let m = lamps(beams);
        assert_eq!((m.watts, m.watts_source.as_str()), (None, "gdtf-vorgabe"));
    }
    assert_eq!(lamps(real).watts, Some(40.0));
    // Auch mit anderem Lampentyp, denn der stimmt in solchen Dateien oft ebenso wenig.
    let tungsten = r#"<Beam Name="A" LampType="Tungsten" PowerConsumption="1000"/>"#;
    assert_eq!(lamps(tungsten).watts, None);
    // Die Angabe für das ganze Gerät geht vor.
    let whole = r#"<WiringObject Name="In" ComponentType="Consumer" ElectricalPayLoad="350"/>"#;
    assert_eq!(lamps(&format!("{default}{whole}")).watts, Some(350.0));
    let gd = zip(&[(
        "description.xml",
        PIXEL
            .replace("WIRING", "")
            .replace(r#""10""#, r#""1000""#)
            .as_bytes(),
    )]);
    let r = import_gdtf(&gd).unwrap();
    assert!(r.notes.iter().any(|n| n.contains("Vorgabewert")));
}
#[test]
fn leerzeichen_im_dateinamen() {
    let gd = zip(&[("description.xml", PIXEL.replace("WIRING", "").as_bytes())]);
    let body = |spec: &str| {
        format!(
            r#"<ChildList><Fixture uuid="A"><GDTFSpec>{spec}</GDTFSpec><GDTFMode>A</GDTFMode></Fixture></ChildList>"#
        )
    };
    for spec in ["Acme@Bar ", "Acme@Bar", "Acme@Bar .gdtf", "acme@bar.gdtf"] {
        for file in ["Acme@Bar .gdtf", "Acme@Bar.gdtf"] {
            let r = import_mvr(&mvr(&body(spec), &[(file, &gd)])).unwrap();
            assert_eq!(r.types[0].channels, [2, 9], "{spec:?} {file:?}");
        }
    }
    // Gibt es beide Schreibweisen, zählt die genau passende.
    let other = zip(&[("description.xml", b"<GDTF><FixtureType Name='X'/></GDTF>")]);
    let files: &[(&str, &[u8])] = &[
        ("Acme@Bar .gdtf", &other),
        ("Acme@Bar.gdtf", &gd),
        ("Acme@Bar  .gdtf", &other),
    ];
    let r = import_mvr(&mvr(&body("Acme@Bar"), files)).unwrap();
    assert_eq!(r.types[0].channels, [2, 9]);
}
#[test]
fn geraete_ohne_position_werden_gemeldet() {
    let at = |m: &str| {
        let b = format!(r#"<ChildList><Fixture uuid="A">{m}</Fixture></ChildList>"#);
        let r = import_mvr(&mvr(&b, &[])).unwrap();
        r.notes.iter().any(|n| n.contains("1 Gerät ohne Position"))
    };
    assert!(at(""));
    assert!(!at("<Matrix>{1,0,0}{0,1,0}{0,0,1}{0,0,0}</Matrix>"));
}

#[test]
fn kennung_und_neueste_fassung() {
    let read = |attribute: &str, inner: &str| {
        let g = gdtf_xml(&format!(
            r#"<GDTF><FixtureType Name="A" {attribute}>{inner}</FixtureType></GDTF>"#
        ))
        .unwrap();
        (g.fixture_type_id, g.revision)
    };
    assert_eq!(read("", ""), (String::new(), String::new()));
    let revisions = r#"<Revisions><Revision Text="neu" Date="2026-02-01T10:00:00"/>
        <Revision Text="alt" Date="2025-12-31T10:00:00"/><Revision Text="ohne Datum"/></Revisions>"#;
    assert_eq!(
        read(r#"FixtureTypeID=" 0A1B ""#, revisions),
        ("0A1B".into(), "neu".into())
    );
}

/// Kleine Dateien, die ohne Grenzen sehr lange rechnen oder den Speicher füllen würden.
#[test]
fn aufwendige_dateien_enden_schnell() {
    let file = |geometries: &str, modes: &str| {
        format!(
            r#"<GDTF><FixtureType Name="A"><Geometries>{geometries}</Geometries><DMXModes>{modes}</DMXModes></FixtureType></GDTF>"#
        )
    };
    // Jede Ebene verweist zehnmal auf die nächste.
    let mut geometries = String::from(r#"<Geometry Name="g5"/>"#);
    for level in 0..5 {
        let next = level + 1;
        let reference = format!(r#"<GeometryReference Name="r" Geometry="g{next}"/>"#);
        geometries += &format!(
            r#"<Geometry Name="g{level}">{}</Geometry>"#,
            reference.repeat(8)
        );
    }
    let channels = r#"<DMXChannel Geometry="g5" Offset="1"/>"#.repeat(20_000);
    let mode = format!(
        r#"<DMXMode Name="M" Geometry="g0"><DMXChannels>{channels}</DMXChannels></DMXMode>"#
    );
    let start = std::time::Instant::now();
    let g = gdtf_xml(&file(&geometries, &mode.repeat(5))).unwrap();
    assert_eq!(g.modes.len(), 5);
    assert!(g.modes.iter().all(|m| m.incomplete && m.watts.is_none()));

    let many: String = (0..60_000).map(|n| format!(" a{n}=''")).collect();
    assert!(gdtf_xml(&file(&format!("<Geometry{many}/>"), "")).is_err());
    let long = "n".repeat(256);
    assert!(gdtf_xml(&file(&format!(r#"<Geometry Name="{long}"/>"#), "")).is_err());
    assert!(gdtf_xml(&file(&format!(r#"<Geometry Name="{}"/>"#, &long[1..]), "")).is_ok());
    let deep = "<Geometry Name=\"g\">".repeat(100_000) + &"</Geometry>".repeat(100_000);
    let _ = gdtf_xml(&file(&deep, r#"<DMXMode Name="M" Geometry="g"/>"#));
    assert!(start.elapsed().as_secs() < 20);
}
