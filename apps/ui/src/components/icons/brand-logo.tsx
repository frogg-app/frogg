import { useMemo } from "react";
import { Image } from "react-native";

import { brand } from "@frogg/branding";
import { brandAssets } from "../../../.generated/branding/assets";
// The in-app mark, not the OS icon: assets.logo is transparent so it sits on the
// active theme background instead of stamping a filled app tile over it. Brands
// that ship no logo fall back to icon.png at build time.
const LOGO_SOURCE = brandAssets["logo.png"];

interface FroggLogoProps {
  size?: number;
  /** Kept for API compatibility with tinted icon components; the Frogg mark is a full-colour raster and ignores it. */
  color?: string;
}

export function BrandLogo({ size = 64 }: FroggLogoProps) {
  const style = useMemo(() => ({ width: size, height: size }), [size]);
  return (
    <Image
      source={LOGO_SOURCE}
      style={style}
      resizeMode="contain"
      accessibilityLabel={brand.name}
    />
  );
}
