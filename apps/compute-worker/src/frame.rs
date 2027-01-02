//! The one message format, used on both the network link and the sandbox channel.
use std::io;

pub const MAX_DATA: usize = 32 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    /// Hub asks for a new browser connection.
    Open = 1,
    Data = 2,
    Close = 3,
    /// Every stream is gone (sandbox stopped, or link lost).
    Reset = 4,
    /// Worker tells the hub what it will accept right now.
    State = 5,
    Ping = 6,
    /// Worker sets the CPU limit inside the sandbox, in percent.
    Cpu = 7,
    /// Text from inside the sandbox, for the worker's console.
    Log = 8,
    /// Hub has approved this worker.
    Approved = 9,
    /// Worker introduces itself: JSON with `name`, `os` and `version`. Shown to the person approving.
    Hello = 10,
    /// Hub's owner said no.
    Rejected = 11,
    /// Worker's CPU use: whole PC, sandbox (255 when unknown) and the limit, in percent.
    Load = 12,
    /// Worker says whether it takes a build now: one byte. Only sent to a hub that said it knows
    /// about builds, by putting `BUILDS` in `Approved`.
    Builds = 13,
    /// Hub asks for a build job. The data is a `builds::Header`; the rest is a `session`.
    Build = 14,
    /// Worker says whether it takes CI jobs now: one byte. Only sent to a hub that put `CI` in
    /// `Approved`, which it only does for a worker that listed `ci` in `Hello`.
    Ci = 15,
    /// Hub asks for a CI job. The data is a `runs::Header`; the rest is a `session`.
    Run = 16,
    /// A CI job's connection to the internet, made by the hub: see `net`. The stream is the
    /// connection's own number.
    Net = 17,
    /// How busy the worker's PC is: a `usage::Usage` as JSON. Only sent to a hub that put `USAGE` in
    /// `Approved`, which it only does for a worker that listed it in `Hello`.
    Usage = 18,
    /// Hub asks the worker to look for its update now, without data: the worker alone decides what it
    /// takes. The worker answers with how that goes, in words. Only sent to one that listed `UPDATE`
    /// in `Hello`.
    Update = 19,
    /// Hub asks the worker to turn its sandbox on (1) or off (0). The worker tells the hub in the same
    /// way whether it takes an off (0.8.14 and newer always do). Only between those that both know `SANDBOX`.
    Sandbox = 20,
    /// Worker says what its `REMOTE_SETTINGS` are: `{ name: number }`. Hub asks for changes in the same
    /// way; the worker keeps them within its limits. Only between those that both know `SETTINGS`.
    Settings = 21,
}

pub const BUILDS: &[u8] = b"builds";
/// Knows about builds and CI jobs.
pub const BUILDS_AND_CI: &[u8] = b"builds,ci";
/// In `Hello`'s `features`.
pub const CI: &str = "ci";
pub const USAGE: &str = "usage";
pub const UPDATE: &str = "update";
/// Of a worker that can run without a sandbox, and of a hub that knows it.
pub const SANDBOX: &str = "sandbox";
/// Of a worker whose settings Frogg can change, and of a hub that knows it.
pub const SETTINGS: &str = "settings";
/// The settings that means. Not the sandbox, which has a permission of its own, nor updates.
/// Switches are 0 or 1.
pub const REMOTE_SETTINGS: [&str; 13] = [
    "inUseCpuPercent",
    "idleCpuPercent",
    "idleMinutes",
    "acceptBuilds",
    "acceptCi",
    "inUseBrowsers",
    "idleBrowsers",
    "sandboxMemoryMb",
    "packCacheMb",
    "busyCpuPercent",
    "busyMemoryPercent",
    "busyGpuPercent",
    "runOnBattery",
];

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub kind: Kind,
    pub stream: u32,
    pub data: Vec<u8>,
}

impl Frame {
    pub fn new(kind: Kind, stream: u32, data: impl Into<Vec<u8>>) -> Self {
        Self {
            kind,
            stream,
            data: data.into(),
        }
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(5 + self.data.len());
        out.push(self.kind as u8);
        out.extend_from_slice(&self.stream.to_le_bytes());
        out.extend_from_slice(&self.data);
        out
    }

    pub fn decode(bytes: &[u8]) -> io::Result<Self> {
        let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m.to_string());
        if bytes.len() < 5 || bytes.len() > 5 + MAX_DATA {
            return Err(bad("bad frame length"));
        }
        let kind = match bytes[0] {
            1 => Kind::Open,
            2 => Kind::Data,
            3 => Kind::Close,
            4 => Kind::Reset,
            5 => Kind::State,
            6 => Kind::Ping,
            7 => Kind::Cpu,
            8 => Kind::Log,
            9 => Kind::Approved,
            10 => Kind::Hello,
            11 => Kind::Rejected,
            12 => Kind::Load,
            13 => Kind::Builds,
            14 => Kind::Build,
            15 => Kind::Ci,
            16 => Kind::Run,
            17 => Kind::Net,
            18 => Kind::Usage,
            19 => Kind::Update,
            20 => Kind::Sandbox,
            21 => Kind::Settings,
            _ => return Err(bad("unknown frame kind")),
        };
        let stream = u32::from_le_bytes(bytes[1..5].try_into().unwrap());
        Ok(Self {
            kind,
            stream,
            data: bytes[5..].to_vec(),
        })
    }
}
