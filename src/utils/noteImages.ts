// Keep ordinary plain notes byte-for-byte. Notes with images use a small JSON
// envelope. Version 2 stores the original text segments in `texts` (so a
// literal U+FFFC survives) and a searchable plain string in `text`. Version 1
// envelopes, written by the first draft of this feature, remain readable.
const marker = "\uFFFC";
const maxImages = 32;
export const noteLimit = 4_000_000;
export const imageTypes = ["image/png", "image/jpeg", "image/webp", "image/gif"];
const imageData = /^data:image\/(?:png|jpeg|webp|gif);base64,[A-Za-z0-9+/]+={0,2}$/;

function validImage(src: unknown): src is string {
  return typeof src === "string" && imageData.test(src);
}

function usableImages(value: unknown, allowEmpty: boolean): value is string[] {
  return Array.isArray(value) &&
    (allowEmpty || value.length > 0) &&
    value.length <= maxImages &&
    value.every(validImage);
}

function fallbackText(parsed: Record<string, unknown>): string {
  if (typeof parsed.text === "string") return parsed.text.replaceAll(marker, " ");
  if (Array.isArray(parsed.texts)) {
    return parsed.texts
      .filter((text): text is string => typeof text === "string")
      .map((text) => text.replaceAll(marker, " "))
      .join(" ");
  }
  return "";
}

/** Returns null only when the body is not a gosslan note envelope at all. */
function decodeEnvelope(body: string): { texts: string[]; images: string[] } | null {
  if (!body.startsWith("{")) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(body);
  } catch {
    return null;
  }
  if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) return null;
  const note = parsed as Record<string, unknown>;
  if (note.gosslanNote !== 1 && note.gosslanNote !== 2) return null;
  if (!("text" in note) && !("texts" in note) && !("images" in note)) return null;

  if (note.gosslanNote === 2) {
    const { texts, images } = note;
    if (
      usableImages(images, true) &&
      Array.isArray(texts) &&
      texts.every((text) => typeof text === "string") &&
      texts.length === images.length + 1
    ) {
      return { texts: [...texts], images: [...images] };
    }
    return { texts: [fallbackText(note)], images: [] };
  }

  const images = note.images;
  if (usableImages(images, false) && typeof note.text === "string") {
    const texts = note.text.split(marker);
    if (texts.length === images.length + 1) {
      return { texts, images: [...images] };
    }
  }
  return { texts: [fallbackText(note)], images: [] };
}

export function decodeNote(body: string): { texts: string[]; images: string[] } {
  // Rows ask for the same body several times in one pass (title, subtitle, search corpus).
  // Keep only the last result so the cache never retains a large note beyond its row.
  if (body === lastBody && lastDecoded) return lastDecoded;
  const decoded = decodeEnvelope(body) ?? { texts: [body], images: [] };
  lastBody = body;
  lastDecoded = decoded;
  return decoded;
}

let lastBody = "";
let lastDecoded: { texts: string[]; images: string[] } | null = null;

export function encodeNote(texts: string[], images: string[]) {
  if (!images.length) {
    const plain = texts[0] ?? "";
    // A plain note that happens to be an envelope must still read back as plain text.
    if (decodeEnvelope(plain) === null) return plain;
    return JSON.stringify({
      gosslanNote: 2,
      text: plain.replaceAll(marker, " "),
      texts: [plain],
      images: [],
    });
  }
  const searchable = texts.map((text) => text.replaceAll(marker, " ")).join(marker);
  return JSON.stringify({ gosslanNote: 2, text: searchable, texts, images });
}

export function noteText(body: string, placeholder: string) {
  return decodeNote(body).texts.join(placeholder);
}

/** Fixed, non-localized separator for search, matching the backend SQL. */
export function noteSearchText(body: string) {
  return decodeNote(body).texts.join(" ").replaceAll(marker, " ");
}
