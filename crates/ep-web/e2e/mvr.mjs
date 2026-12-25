// Erzeugt MVR-Dateien und andere Archive für die Klicktests. Alles darin ist erfunden.
import { crc32, deflateRawSync } from "node:zlib";

/** Ein ZIP-Archiv. Ohne `level` sind die Dateien nicht gepackt. */
export function zip(files, level) {
  const [parts, directory] = [[], []];
  let offset = 0;
  for (const [name, content] of Object.entries(files)) {
    const [file, plain] = [Buffer.from(name), Buffer.from(content)];
    const data = level === undefined ? plain : deflateRawSync(plain, { level });
    const shared = Buffer.alloc(26);
    shared.writeUInt16LE(20, 0);
    shared.writeUInt16LE(level === undefined ? 0 : 8, 4);
    shared.writeUInt32LE(crc32(plain), 10);
    shared.writeUInt32LE(data.length, 14);
    shared.writeUInt32LE(plain.length, 18);
    shared.writeUInt16LE(file.length, 22);
    const rest = Buffer.alloc(14);
    rest.writeUInt32LE(offset, 10);
    const local = Buffer.concat([Buffer.from("PK\x03\x04"), shared, file, data]);
    parts.push(local);
    directory.push(Buffer.concat([Buffer.from("PK\x01\x02\x14\0"), shared, rest, file]));
    offset += local.length;
  }
  const central = Buffer.concat(directory);
  const end = Buffer.alloc(22);
  end.write("PK\x05\x06");
  end.writeUInt16LE(directory.length, 8);
  end.writeUInt16LE(directory.length, 10);
  end.writeUInt32LE(central.length, 12);
  end.writeUInt32LE(offset, 16);
  return Buffer.concat([...parts, central, end]);
}

/** Gleiche Scheinwerfer in einer Reihe, ohne Leistung und ohne Adresse. */
export const spots = (count) =>
  Array.from({ length: count }, (_, index) => ({ number: index + 1, x: index, y: 0 }));

/** Verbindet Ausgang und Eingang zweier Geräte. `to` ist die Kennung des Ziels. */
export const cable = (to, output = "Out") =>
  `<Connection own="Base.${output}" other="Base.In" toObject="${to}"/>`;

export const uuid = (number) => `0000${String(number).padStart(4, "0")}-aaaa-bbbb-cccc-000000000000`;

/** Geräteprofil mit DMX-Ein- und Ausgängen. */
function gdtf(name, outputs, channels) {
  const plug = (plug, kind) => `<WiringObject Name="${plug}" SignalType="DMX512" ComponentType="${kind}"/>`;
  const plugs = plug("In", "Input") + outputs.map((output) => plug(output, "Output")).join("");
  const channel = channels ? `<DMXChannel Geometry="Base" Offset="${channels}"/>` : "";
  return zip({
    "description.xml": `<GDTF><FixtureType Name="${name}"><Geometries><Geometry Name="Base">${plugs}</Geometry></Geometries>
      <DMXModes><DMXMode Name="Standard" Geometry="Base"><DMXChannels>${channel}</DMXChannels></DMXMode></DMXModes></FixtureType></GDTF>`,
  });
}

/**
 * Eine MVR-Datei. Mit `channels` liegen Geräteprofile bei, sonst fehlen sie wie
 * in vielen echten Dateien. `node` ergänzt einen Node mit diesen Kabeln.
 */
export function mvr(fixtures, { channels, node } = {}) {
  const matrix = (x, y, z) => `<Matrix>{1,0,0}{0,1,0}{0,0,1}{${x * 1000},${y * 1000},${z * 1000}}</Matrix>`;
  const objects = fixtures.map(({ number, name = `Spot ${number}`, id = 100 + number, x, y, address, cables = "" }) => `
    <Fixture uuid="${uuid(number)}" name="${name}">
      ${matrix(x, y, 6)}
      <GDTFSpec>Muster@Spot.gdtf</GDTFSpec><GDTFMode>Standard</GDTFMode><FixtureID>${id}</FixtureID>
      ${address ? `<Addresses><Address break="0">${address}</Address></Addresses>` : ""}
      <Connections>${cables}</Connections>
    </Fixture>`);
  if (node) {
    objects.push(`<SceneObject uuid="node" name="Node Bühne">${matrix(-2, 0, 6)}
      <GDTFSpec>Muster@Node.gdtf</GDTFSpec><GDTFMode>Standard</GDTFMode><Connections>${node}</Connections></SceneObject>`);
  }
  const files = {
    "GeneralSceneDescription.xml": `<?xml version="1.0"?><GeneralSceneDescription verMajor="1" verMinor="6"><Scene><Layers>
      <Layer name="Licht"><ChildList>${objects.join("")}</ChildList></Layer></Layers></Scene></GeneralSceneDescription>`,
  };
  if (channels) {
    files["Muster@Spot.gdtf"] = gdtf("Spot", ["Out"], channels);
    files["Muster@Node.gdtf"] = gdtf("Node", ["A", "B"], 0);
  }
  return { name: "buehne.mvr", mimeType: "application/octet-stream", buffer: zip(files) };
}

/** Eine GDTF-Datei mit einem erfundenen Gerät. */
export function gdtfFile({ name = "Spot 1", id = "CC000000-0000-0000-0000-000000000001", revision = "Erste Fassung", modes = { Basic: "1,2", Extended: "1,2,3" } } = {}) {
  const list = Object.entries(modes).map(([mode, offset]) => `<DMXMode Name="${mode}" Geometry="Body"><DMXChannels>
    <DMXChannel DMXBreak="1" Geometry="Body" Offset="${offset}"/></DMXChannels></DMXMode>`);
  const xml = `<?xml version="1.0"?><GDTF DataVersion="1.2"><FixtureType Name="${name}" Manufacturer="Beispiel" FixtureTypeID="${id}">
    <Geometries><Geometry Name="Body"/></Geometries><DMXModes>${list.join("")}</DMXModes>
    <Revisions><Revision Text="${revision}" Date="2026-01-01T00:00:00"/></Revisions></FixtureType></GDTF>`;
  return zip({ "description.xml": xml });
}
