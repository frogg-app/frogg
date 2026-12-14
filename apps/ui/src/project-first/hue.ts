/**
 * A stable accent per project name, hashed onto 24 hues so neighbours rarely match.
 *
 * Ported from Frogg Next (`hueOf`), so a project wears the same colour in both clients.
 */
export function projectHue(name: string, scheme: "light" | "dark"): string {
  let hash = 0;
  for (let index = 0; index < name.length; index += 1) {
    hash = (Math.imul(hash, 31) + name.charCodeAt(index)) | 0;
  }
  const light = scheme === "light";
  return hslToHex((Math.abs(hash) % 24) * 15, light ? 0.55 : 0.6, light ? 0.4 : 0.68);
}

function hslToHex(hue: number, saturation: number, lightness: number): string {
  const a = saturation * Math.min(lightness, 1 - lightness);
  const channel = (n: number) => {
    const k = (n + hue / 30) % 12;
    const value = lightness - a * Math.max(-1, Math.min(k - 3, 9 - k, 1));
    return Math.round(value * 255)
      .toString(16)
      .padStart(2, "0");
  };
  return `#${channel(0)}${channel(8)}${channel(4)}`;
}

/** The project's initial for its avatar. */
export function projectInitial(name: string): string {
  const first = Array.from(name.trim())[0];
  return first ? first.toUpperCase() : "?";
}
