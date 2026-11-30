import { readFileSync, writeFileSync } from "node:fs";
import { deflateSync, inflateSync } from "node:zlib";

const PNG_SIG = Buffer.from([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]);

function paeth(a, b, c) {
  const p = a + b - c;
  const pa = Math.abs(p - a);
  const pb = Math.abs(p - b);
  const pc = Math.abs(p - c);
  return pa <= pb && pa <= pc ? a : pb <= pc ? b : c;
}

function decode(buf) {
  if (!buf.subarray(0, 8).equals(PNG_SIG)) throw new Error("不是 PNG");
  const idat = [];
  let width = 0;
  let height = 0;
  let channels = 0;
  for (let pos = 8; pos < buf.length;) {
    const length = buf.readUInt32BE(pos);
    const type = buf.toString("ascii", pos + 4, pos + 8);
    const data = buf.subarray(pos + 8, pos + 8 + length);
    if (type === "IHDR") {
      width = data.readUInt32BE(0);
      height = data.readUInt32BE(4);
      if (data[8] !== 8 || data[12] !== 0 || ![2, 6].includes(data[9])) throw new Error("仅支持 8 位非交错 RGB/RGBA PNG");
      channels = data[9] === 6 ? 4 : 3;
    } else if (type === "IDAT") idat.push(data);
    pos += length + 12;
  }
  const stride = width * channels;
  const raw = inflateSync(Buffer.concat(idat));
  const pixels = Buffer.alloc(stride * height);
  let src = 0;
  for (let y = 0; y < height; y++) {
    const filter = raw[src++];
    for (let x = 0; x < stride; x++) {
      const i = y * stride + x;
      const left = x >= channels ? pixels[i - channels] : 0;
      const up = y ? pixels[i - stride] : 0;
      const upLeft = y && x >= channels ? pixels[i - stride - channels] : 0;
      let value = raw[src++];
      if (filter === 1) value += left;
      else if (filter === 2) value += up;
      else if (filter === 3) value += Math.floor((left + up) / 2);
      else if (filter === 4) value += paeth(left, up, upLeft);
      else if (filter !== 0) throw new Error(`不支持的行滤镜 ${filter}`);
      pixels[i] = value & 255;
    }
  }
  return { width, height, channels, pixels };
}

function crc32(buf) {
  let crc = 0xffffffff;
  for (const byte of buf) {
    crc ^= byte;
    for (let i = 0; i < 8; i++) crc = (crc >>> 1) ^ ((crc & 1) ? 0xedb88320 : 0);
  }
  return (crc ^ 0xffffffff) >>> 0;
}

function chunk(type, data) {
  const head = Buffer.alloc(8);
  head.writeUInt32BE(data.length, 0);
  head.write(type, 4, "ascii");
  const crc = Buffer.alloc(4);
  crc.writeUInt32BE(crc32(Buffer.concat([head.subarray(4), data])), 0);
  return Buffer.concat([head, data, crc]);
}

function ranges(source, target) {
  const scale = source / target;
  return Array.from({ length: target }, (_, i) => {
    const start = i * scale;
    const end = (i + 1) * scale;
    const first = Math.floor(start);
    const last = Math.min(source - 1, Math.ceil(end) - 1);
    const samples = [];
    let total = 0;
    for (let j = first; j <= last; j++) {
      const weight = Math.min(end, j + 1) - Math.max(start, j);
      if (weight > 0) {
        samples.push([j, weight]);
        total += weight;
      }
    }
    return { samples, total };
  });
}

function encode(width, height, pixels) {
  const stride = width * 4;
  const raw = Buffer.alloc((stride + 1) * height);
  for (let y = 0; y < height; y++) pixels.copy(raw, y * (stride + 1) + 1, y * stride, (y + 1) * stride);
  const ihdr = Buffer.alloc(13);
  ihdr.writeUInt32BE(width, 0);
  ihdr.writeUInt32BE(height, 4);
  ihdr[8] = 8;
  ihdr[9] = 6;
  return Buffer.concat([PNG_SIG, chunk("IHDR", ihdr), chunk("IDAT", deflateSync(raw, { level: 9 })), chunk("IEND", Buffer.alloc(0))]);
}

export function resizePng(input, output, width, height) {
  const image = decode(readFileSync(input));
  const xs = ranges(image.width, width);
  const ys = ranges(image.height, height);
  const pixels = Buffer.alloc(width * height * 4);
  for (let y = 0; y < height; y++) {
    for (let x = 0; x < width; x++) {
      let alpha = 0;
      let red = 0;
      let green = 0;
      let blue = 0;
      let total = 0;
      for (const [sy, wy] of ys[y].samples) {
        for (const [sx, wx] of xs[x].samples) {
          const i = (sy * image.width + sx) * image.channels;
          const a = image.channels === 4 ? image.pixels[i + 3] : 255;
          const weight = wx * wy;
          alpha += a * weight;
          red += image.pixels[i] * a * weight;
          green += image.pixels[i + 1] * a * weight;
          blue += image.pixels[i + 2] * a * weight;
          total += weight;
        }
      }
      const o = (y * width + x) * 4;
      pixels[o] = alpha ? Math.round(red / alpha) : 0;
      pixels[o + 1] = alpha ? Math.round(green / alpha) : 0;
      pixels[o + 2] = alpha ? Math.round(blue / alpha) : 0;
      pixels[o + 3] = Math.round(alpha / total);
    }
  }
  writeFileSync(output, encode(width, height, pixels));
}
