import assert from "node:assert/strict";
import { test } from "node:test";
import {
  cacheDir,
  libDir,
  packagesForLibs,
  parseMissingLibs,
  withLibraryPath,
} from "./chromium-libs.mjs";

const LDD = `	linux-vdso.so.1 (0x00007ffd)
	libnspr4.so => not found
	libnss3.so => not found
	libnssutil3.so => not found
	libasound.so.2 => not found
	libnspr4.so => not found
	libc.so.6 => /lib/x86_64-linux-gnu/libc.so.6 (0x00007f)
`;

test("parseMissingLibs lists each not-found library once", function () {
  assert.deepEqual(parseMissingLibs(LDD), [
    "libnspr4.so",
    "libnss3.so",
    "libnssutil3.so",
    "libasound.so.2",
  ]);
  assert.deepEqual(parseMissingLibs("\tlibc.so.6 => /lib/libc.so.6 (0x1)\n"), []);
});

test("packagesForLibs maps libraries to Ubuntu packages and reports unknown ones", function () {
  assert.deepEqual(packagesForLibs(parseMissingLibs(LDD)), {
    packages: ["libnspr4", "libnss3", "libasound2t64"],
    unknown: [],
  });
  assert.deepEqual(packagesForLibs(["libgbm.so.1"]), { packages: [], unknown: ["libgbm.so.1"] });
});

test("cacheDir honours XDG_CACHE_HOME and libDir points at the multiarch lib dir", function () {
  const cache = cacheDir({ XDG_CACHE_HOME: "/tmp/xdg" });
  assert.equal(cache, "/tmp/xdg/frogg-chromium-libs");
  assert.equal(libDir(cache), "/tmp/xdg/frogg-chromium-libs/usr/lib/x86_64-linux-gnu");
});

test("withLibraryPath prepends to an existing LD_LIBRARY_PATH", function () {
  assert.equal(withLibraryPath({}, "/a").LD_LIBRARY_PATH, "/a");
  assert.equal(withLibraryPath({ LD_LIBRARY_PATH: "/b" }, "/a").LD_LIBRARY_PATH, "/a:/b");
});
