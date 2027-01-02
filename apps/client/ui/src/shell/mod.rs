//! The app shell (ui-next `app/index.tsx`, Rail, StatusBar, PhoneTabs, Palette, toasts):
//! layouts per form factor, navigation chrome and the overlays every screen shares.

pub mod agent_link;
pub mod back;
pub mod bug_report;
pub mod crash;
pub mod guest;
pub mod guest_sign_in;
pub mod home;
pub mod host_sheet;
pub mod keyboard;
pub mod keys;
pub mod layout;
pub mod modal_stack;
pub mod nav_history;
pub mod navs;
pub mod palette;
pub mod panel_head;
pub mod phone_tabs;
pub mod popout;
pub mod popout_list;
pub mod rail;
pub mod side_chats;
pub mod side_nav;
pub mod sizer;
pub mod status_bar;
pub mod title_bar;
pub mod toast;
pub mod tools;
pub mod usage_meter;

pub use layout::Shell;
