# File viewers

What the Files tool loads, on demand, for files the WebView can't show by itself.

| Folder     | Package                      | License           | For                  |
| ---------- | ---------------------------- | ----------------- | -------------------- |
| `pdfjs/`   | `pdfjs-dist` 6.5.438, legacy | Apache-2.0        | PDF                  |
| `libheif/` | `libheif-js` 1.23.7          | LGPL-3.0          | HEIC and HEIF photos |
| `utif/`    | `utif2` 4.1.0, `pako` 2.2.0  | MIT, MIT and Zlib | TIFF                 |

Those are copied unchanged from the npm packages; replace the files to update one. `viewer.js`
(PDF pages, fonts, decoded pictures) and `decode-worker.js` are ours. All of it must run under the
app's CSP: no `eval`, no `blob:` workers.
`apps/client/e2e/file-viewers.mts` opens one of each.
