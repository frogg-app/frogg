# Projects tree v9: density modes, animated

Every frame and PNG has its mode burned in at the top ("Comfortable · t2", "Compact · t3").
Hosts are top-level sections; projects never merge across hosts. No provider labels on the right; provider = small grey logo, account as quiet text.

- comfortable.gif (t2): two-line rows (logo · account · time).
- compact.gif (t3): one-line rows with logo · account inline after the title.

Loop (~10.5s): a subagent spins up under "UX research" → "Fix lint" goes working → needs you (!) → "Mac Leptos panic" fails → both subagents finish → "UX research" finishes as unread (tint fades in) and slides to the top of its project → "Fix lint" resumes working.
Key frames: `<mode>-start.png`, `-needs.png`, `-failed.png`, `-unread.png`. Source: `src/v9.html` (static page on the CI bundle's theme CSS), captured by `src/v9cap.mjs`.
