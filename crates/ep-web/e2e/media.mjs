// Ein Bild und ein Video für die Klicktests.
import { readFile } from "node:fs/promises";
import { crc32, deflateSync } from "node:zlib";

/** Ein Bild in einer Farbe. */
function png(width, height, color) {
  const chunk = (type, data) => {
    const body = Buffer.concat([Buffer.from(type), data]);
    const [size, sum] = [Buffer.alloc(4), Buffer.alloc(4)];
    size.writeUInt32BE(data.length);
    sum.writeUInt32BE(crc32(body));
    return Buffer.concat([size, body, sum]);
  };
  const head = Buffer.alloc(13);
  head.writeUInt32BE(width, 0);
  head.writeUInt32BE(height, 4);
  head.set([8, 2, 0, 0, 0], 8);
  const line = Buffer.concat([Buffer.from([0]), ...Array(width).fill(Buffer.from(color))]);
  const pixels = deflateSync(Buffer.concat(Array(height).fill(line)));
  const signature = Buffer.from([137, 80, 78, 71, 13, 10, 26, 10]);
  return Buffer.concat([signature, chunk("IHDR", head), chunk("IDAT", pixels), chunk("IEND", Buffer.alloc(0))]);
}

export const photo = { name: "Bühne.png", mimeType: "image/png", buffer: png(320, 200, [40, 120, 160]) };

/** Zwei Sekunden Testbild, 160 mal 90 Punkte, erzeugt mit `testsrc` von FFmpeg. */
export const clip = {
  name: "Probe.webm",
  mimeType: "video/webm",
  buffer: await readFile(new URL("clip.webm", import.meta.url)),
};

/** Vier Sekunden Testbild mit Ton, dazu noch `sine` von FFmpeg. */
export const longClip = {
  name: "Probe lang.webm",
  mimeType: "video/webm",
  buffer: await readFile(new URL("clip-long.webm", import.meta.url)),
};
