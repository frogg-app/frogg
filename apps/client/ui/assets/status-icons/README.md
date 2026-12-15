# Session status icons

Agreed in #frogg-app for the UI update: set D (paz) with Steve's tick for "Ready to review".
Mockup: `docs/mockups/status-icons/`.

| State            | File                                                  | Motion                                            |
| ---------------- | ----------------------------------------------------- | ------------------------------------------------- |
| Ready to review  | `review.svg`                                          | gentle pop (scale 1 → 1.3, 1.6s ease-in-out loop) |
| Needs permission | `permission.svg` (`permission-alt.svg` = `!` variant) | blink (opacity dip to .25, 1.2s loop)             |
| Working          | `working.svg`                                         | spin (1.2s linear loop)                           |
| Failed           | `failed.svg`                                          | none                                              |
| Idle             | `idle.svg`                                            | none                                              |

Next scope: icons become part of the theme, with built-in sets like this one and user uploads.
