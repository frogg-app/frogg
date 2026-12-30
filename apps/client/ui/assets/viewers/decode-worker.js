// Decodes a HEIC or TIFF picture to RGBA off the main thread. A classic worker: UTIF relies on
// sloppy mode, and importScripts keeps each decoder unloaded until a picture needs it.
/* global importScripts, libheif, UTIF */
/* oxlint-disable unicorn/require-post-message-target-origin -- a worker's has no origin */

async function heic(bytes) {
  importScripts("libheif/libheif-bundle.js");
  const lib = await libheif();
  const images = new lib.HeifDecoder().decode(bytes);
  if (!images.length) throw new Error("no picture in the file");
  const image = images.find((i) => i.is_primary()) ?? images[0];
  const width = image.get_width();
  const height = image.get_height();
  const data = new Uint8ClampedArray(width * height * 4);
  await new Promise((resolve, reject) => {
    image.display({ data, width, height }, (out) => {
      if (out) resolve();
      else reject(new Error("the picture could not be decoded"));
    });
  });
  return { width, height, data };
}

function tiff(bytes) {
  importScripts("utif/pako_inflate.min.js", "utif/UTIF.js");
  // The first page with pixels; the rest are thumbnails or further pages.
  const page = UTIF.decode(bytes.buffer).find((p) => p.t256 && p.t257);
  if (!page) throw new Error("no picture in the file");
  UTIF.decodeImage(bytes.buffer, page);
  const rgba = UTIF.toRGBA8(page);
  return { width: page.width, height: page.height, data: new Uint8ClampedArray(rgba) };
}

self.addEventListener("message", async ({ data: { kind, buffer } }) => {
  try {
    const bytes = new Uint8Array(buffer);
    const image = kind === "tiff" ? tiff(bytes) : await heic(bytes);
    self.postMessage({ image }, { transfer: [image.data.buffer] });
  } catch (error) {
    self.postMessage({ error: String(error?.message ?? error) });
  }
});
