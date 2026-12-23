// Ein Video über 100 MB hochladen. Die Dateiliste zeigt ein Bild daraus, ohne dass
// jemand etwas anklickt. Wie viel die App dafür lädt, prüft `main.rs`.
// Die Bilder sind rot und mit `ffmpeg` erzeugt: -f lavfi -i color=red:s=64x48:r=5:d=1
const bytes = (text) => Uint8Array.from(atob(text), (letter) => letter.charCodeAt(0));
const mebibyte = new Uint8Array(1024 * 1024);
const megabytes = 120;
/** Hinter dem kurzen Film steht nur noch Füllung, die MP4 als `free` vorsieht. */
const mp4 = () => {
  const film = bytes("AAAAIGZ0eXBpc29tAAACAGlzb21pc28yYXZjMW1wNDEAAAMTbW9vdgAAAGxtdmhkAAAAAAAAAAAAAAAAAAAD6AAAA+gAAQAAAQAAAAAAAAAAAAAAAAEAAAAAAAAAAAAAAAAAAAABAAAAAAAAAAAAAAAAAABAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAgAAAmJ0cmFrAAAAXHRraGQAAAADAAAAAAAAAAAAAAABAAAAAAAAA+gAAAAAAAAAAAAAAAAAAAAAAAEAAAAAAAAAAAAAAAAAAAABAAAAAAAAAAAAAAAAAABAAAAAAEAAAAAwAAAAAAAkZWR0cwAAABxlbHN0AAAAAAAAAAEAAAPoAAAAAAABAAAAAAHabWRpYQAAACBtZGhkAAAAAAAAAAAAAAAAAAAoAAAAKABVxAAAAAAALWhkbHIAAAAAAAAAAHZpZGUAAAAAAAAAAAAAAABWaWRlb0hhbmRsZXIAAAABhW1pbmYAAAAUdm1oZAAAAAEAAAAAAAAAAAAAACRkaW5mAAAAHGRyZWYAAAAAAAAAAQAAAAx1cmwgAAAAAQAAAUVzdGJsAAAAuXN0c2QAAAAAAAAAAQAAAKlhdmMxAAAAAAAAAAEAAAAAAAAAAAAAAAAAAAAAAEAAMABIAAAASAAAAAAAAAABDExhdmMgbGlieDI2NAAAAAAAAAAAAAAAAAAAAAAAAAAAGP//AAAAL2F2Y0MBQsAK/+EAF2dCwArZBHsBEAAAAwAQAAADAKDxImSAAQAFaMuDyyAAAAAQcGFzcAAAAAEAAAABAAAAFGJ0cnQAAAAAAAAV6AAAFegAAAAYc3R0cwAAAAAAAAABAAAABQAACAAAAAAUc3RzcwAAAAAAAAABAAAAAQAAABxzdHNjAAAAAAAAAAEAAAABAAAABQAAAAEAAAAoc3RzegAAAAAAAAAAAAAABQAAApUAAAAKAAAACgAAAAoAAAAKAAAAFHN0Y28AAAAAAAAAAQAAA0MAAAA9dWR0YQAAADVtZXRhAAAAAAAAACFoZGxyAAAAAAAAAABtZGlyYXBwbAAAAAAAAAAAAAAAAAhpbHN0AAAACGZyZWUAAALFbWRhdAAAAnAGBf//bNxF6b3m2Ui3lizYINkj7u94MjY0IC0gY29yZSAxNjQgcjMxMDggMzFlMTlmOSAtIEguMjY0L01QRUctNCBBVkMgY29kZWMgLSBDb3B5bGVmdCAyMDAzLTIwMjMgLSBodHRwOi8vd3d3LnZpZGVvbGFuLm9yZy94MjY0Lmh0bWwgLSBvcHRpb25zOiBjYWJhYz0wIHJlZj0zIGRlYmxvY2s9MTowOjAgYW5hbHlzZT0weDE6MHgxMTEgbWU9aGV4IHN1Ym1lPTcgcHN5PTEgcHN5X3JkPTEuMDA6MC4wMCBtaXhlZF9yZWY9MSBtZV9yYW5nZT0xNiBjaHJvbWFfbWU9MSB0cmVsbGlzPTEgOHg4ZGN0PTAgY3FtPTAgZGVhZHpvbmU9MjEsMTEgZmFzdF9wc2tpcD0xIGNocm9tYV9xcF9vZmZzZXQ9LTIgdGhyZWFkcz0xIGxvb2thaGVhZF90aHJlYWRzPTEgc2xpY2VkX3RocmVhZHM9MCBucj0wIGRlY2ltYXRlPTEgaW50ZXJsYWNlZD0wIGJsdXJheV9jb21wYXQ9MCBjb25zdHJhaW5lZF9pbnRyYT0wIGJmcmFtZXM9MCB3ZWlnaHRwPTAga2V5aW50PTI1MCBrZXlpbnRfbWluPTUgc2NlbmVjdXQ9NDAgaW50cmFfcmVmcmVzaD0wIHJjX2xvb2thaGVhZD00MCByYz1jcmYgbWJ0cmVlPTEgY3JmPTIzLjAgcWNvbXA9MC42MCBxcG1pbj0wIHFwbWF4PTY5IHFwc3RlcD00IGlwX3JhdGlvPTEuNDAgYXE9MToxLjAwAIAAAAAdZYiEBHxGKAAKSccAASOY4AAtrScnJ111111114AAAAAGQZo4CPjYAAAABkGaVAI+NgAAAAZBmmAQ8bAAAAAGQZqAP8bA");
  const box = new DataView(new ArrayBuffer(8));
  box.setUint32(0, 8 + megabytes * mebibyte.length);
  box.setUint32(4, 0x66726565);
  return [film, box, ...Array(megabytes).fill(mebibyte)];
};
/** Jede Sekunde ein Bild und 1 MB Füllung. Füllung am Ende lehnt GStreamer ab. */
const webm = () => {
  const element = (id, ...parts) => {
    const size = new DataView(new ArrayBuffer(8));
    size.setBigUint64(0, (1n << 56n) | BigInt(new Blob(parts).size));
    return new Blob([Uint8Array.from(id), size, ...parts]);
  };
  const start = bytes("GkXfo59ChoEBQveBAULygQRC84EIQoKEd2VibUKHgQJChYEC");
  const info = bytes("FUmpZqAq17GDD0JATYCETGF2ZldBhExhdmZEiYhAj0AAAAAAAA==");
  new DataView(info.buffer).setFloat64(29, megabytes * 1000);
  const tracks = bytes("FlSua8GuAQAAAAAAADjXgQFzxYgAAAAAAAAAAZyBACK1nIN1bmSIgQCGhVZfVlA4g4EBI+ODhAvrwgDgibCBQLqBMJqBAg==");
  const picture = bytes("o8KBAACAkAMAnQEqQAAwAABHCIWFiIWEiAICAnWqA/gD+gIHO3nizzMeXgD+/W7z/+OZNzDE/45t//FhPA4oyP/xUQA=");
  const clusters = Array.from({ length: megabytes }, (_, second) => {
    const time = new DataView(new ArrayBuffer(4));
    time.setUint32(0, second * 1000);
    return element([0x1f, 0x43, 0xb6, 0x75], element([0xe7], time), picture, element([0xec], mebibyte));
  });
  return [start, element([0x18, 0x53, 0x80, 0x67], info, tracks, ...clusters)];
};
// Nicht jedes Linux spielt H.264 ab und nicht jeder Mac WebM.
const playsMp4 = document.createElement("video").canPlayType('video/mp4; codecs="avc1.42c00a"');
const film = playsMp4 ? new File(mp4(), "Aufbau.mp4") : new File(webm(), "Aufbau.webm");
const project = await until("Projekt", () => document.querySelector("a[href^='#/projekte/']"));
location.hash = `${project.hash}/dateien`;
const input = await until("Dateiauswahl", () => document.querySelector("input[type=file][multiple]"));
const chosen = new DataTransfer();
chosen.items.add(film);
input.files = chosen.files;
input.dispatchEvent(new Event("change", { bubbles: true }));
await until("Ansehen", () => document.querySelector(`button[aria-label='Ansehen: ${film.name}']:enabled`), 40000);
const picture = await until(`Bild aus ${film.name}`, () => document.querySelector(".thumbnail img"));
check(`Bild ${picture.src.slice(0, 40)}`, picture.src.startsWith("data:image/jpeg"));
await picture.decode();
const canvas = document.createElement("canvas");
const context = canvas.getContext("2d");
context.drawImage(picture, 0, 0);
const color = context.getImageData(70, 70, 1, 1).data;
check(`Farbe: ${color}`, color[0] > 200 && color[1] < 60 && color[2] < 60);
location.hash = "#/";
await shows("Alles ist auf dem Server");
