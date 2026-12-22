// Baut kleine erfundene 3D-Modelle für die Klicktests.

/** `boxes`: Name, Ecke und Maße in Metern. `image` ist die Adresse eines Bildes darauf. */
export function glb(boxes, image) {
  const corners = [0, 1, 2, 3, 4, 5, 6, 7].map((i) => [i & 1, (i >> 1) & 1, i >> 2]);
  const faces = [0, 2, 1, 1, 2, 3, 4, 5, 6, 5, 7, 6, 0, 1, 4, 1, 5, 4, 2, 6, 3, 3, 6, 7, 0, 4, 2, 2, 4, 6, 1, 3, 5, 3, 7, 5];
  const binary = Buffer.concat([
    Buffer.from(new Float32Array(corners.flat()).buffer),
    Buffer.from(new Uint16Array(faces).buffer),
  ]);
  const material = image ? { pbrMetallicRoughness: { baseColorTexture: { index: 0 } } } : {};
  const scene = {
    asset: { version: "2.0" },
    scene: 0,
    scenes: [{ nodes: boxes.map((_, index) => index) }],
    nodes: boxes.map(([name, translation, scale]) => ({ name, translation, scale, mesh: 0 })),
    meshes: [{ primitives: [{ attributes: { POSITION: 0 }, indices: 1, material: 0 }] }],
    materials: [{ ...material, doubleSided: true }],
    buffers: [{ byteLength: binary.length }],
    bufferViews: [
      { buffer: 0, byteLength: 96 },
      { buffer: 0, byteOffset: 96, byteLength: 72 },
    ],
    accessors: [
      { bufferView: 0, componentType: 5126, count: 8, type: "VEC3", min: [0, 0, 0], max: [1, 1, 1] },
      { bufferView: 1, componentType: 5123, count: 36, type: "SCALAR" },
    ],
    ...(image && { textures: [{ source: 0 }], images: [{ uri: image }] }),
  };
  const json = Buffer.from(JSON.stringify(scene));
  const text = Buffer.concat([json, Buffer.alloc(-json.length & 3, " ")]);
  const words = (...numbers) => Buffer.from(new Uint32Array(numbers).buffer);
  return Buffer.concat([
    words(0x46546c67, 2, 28 + text.length + binary.length),
    words(text.length, 0x4e4f534a), text,
    words(binary.length, 0x004e4942), binary,
  ]);
}

/** Ein Raum von 12 mal 10 Metern mit Decke. */
export const hall = (extra = [], image) => glb([
  ["Boden", [0, -0.2, 0], [12, 0.2, 10]],
  ["Decke", [0, 4, 0], [12, 0.2, 10]],
  ["Wand_hinten", [0, 0, -0.2], [12, 4, 0.2]],
  ["Wand_vorne", [0, 0, 10], [12, 4, 0.2]],
  ["Wand_links", [-0.2, 0, 0], [0.2, 4, 10]],
  ["Wand_rechts", [12, 0, 0], [0.2, 4, 10]],
  ...extra,
], image);
