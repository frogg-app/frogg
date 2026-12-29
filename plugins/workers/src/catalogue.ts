// The tool packs people can add for sandboxes, from official downloads only. Each is pinned by version
// and SHA-256, and unpacks without an installer. They are for the host's own use: each tool keeps its
// own licence, so packs are never published.

/** Terms a person has to accept before the tool is downloaded. */
export interface Terms {
  /** Names these exact terms. A new version of them needs a new ID, and so a new answer. */
  id: string;
  title: string;
  by: string;
  url: string;
}

export interface Part {
  url: string;
  sha: string;
  /** Drops the archive's own top folder. */
  strip?: boolean;
  /** The folder in the pack. */
  to?: string;
}

export interface Tool {
  title: string;
  what: string;
  version: string;
  licence: { name: string; url: string };
  terms?: Terms;
  /** Size of the downloads. */
  mb: number;
  parts: Part[];
  drop?: string[];
  /** Files to add, by path. */
  files?: Record<string, string>;
  path?: string[];
  env?: Record<string, string>;
}

const GOOGLE = "https://dl.google.com/android/repository";
const RUNNER = "2.339.1";
const NODE = "22.23.2";
const github = (repo: string, file: string) =>
  `https://github.com/${repo}/releases/download/${file}`;

const TEMURIN = {
  name: "GPL 2.0 with Classpath Exception",
  url: "https://openjdk.org/legal/gplv2+ce.html",
};
const JDK17: Part = {
  url: github(
    "adoptium/temurin17-binaries",
    "jdk-17.0.21.1%2B2/OpenJDK17U-jdk_x64_windows_hotspot_17.0.21.1_2.zip",
  ),
  sha: "eafba0944f777abdc74d5aad16049c9b5a1275b6ce99e2939ba9f7f3e6f08c87",
  strip: true,
};

export const ANDROID_TERMS: Terms = {
  id: "android-sdk-license-24333f8a",
  title: "Android Software Development Kit License Agreement",
  by: "Google",
  url: "https://developer.android.com/studio/terms",
};
const DOTNET_TERMS: Terms = {
  id: "dotnet-library-license",
  title: ".NET Library License and Windows SDK License",
  by: "Microsoft",
  url: "https://github.com/dotnet/core/blob/main/license-information-windows.md",
};

export const CATALOGUE: Record<string, Record<string, Tool>> = {
  windows: {
    // GitHub's own hashes, from the release.
    "github-runner": {
      title: "GitHub Actions runner",
      what: "Needed for every GitHub job",
      version: RUNNER,
      licence: { name: "MIT", url: "https://github.com/actions/runner/blob/main/LICENSE" },
      mb: 104,
      parts: [
        {
          url: github("actions/runner", `v${RUNNER}/actions-runner-win-x64-${RUNNER}.zip`),
          sha: "f9db00513c1fd98332b2a58c3a4ddc9598074e90f729f465c71a3057048ec54d",
        },
      ],
    },
    // The full one, not MinGit: steps with `shell: bash` need its Bash.
    git: {
      title: "Git",
      what: "Git for Windows with Bash. Added to every GitHub job",
      version: "2.56.1.2",
      licence: { name: "GPL 2.0", url: "https://github.com/git/git/blob/master/COPYING" },
      mb: 100,
      parts: [
        {
          url: github("git-for-windows/git", "v2.56.1.windows.2/Git-2.56.1.2-64-bit.tar.bz2"),
          sha: "72af905d9b890c0d3f9d5107dad790cc9a6218d9fd66514556cb790e5ea91875",
        },
      ],
      drop: ["dev", "tmp", "ucrt64/share/doc", "usr/share/doc", "usr/share/man"],
      path: ["cmd", "bin", "usr/bin"],
    },
    powershell: {
      title: "PowerShell 7",
      what: "For steps with shell: pwsh. Windows has only PowerShell 5",
      version: "7.7.1",
      licence: {
        name: "MIT",
        url: "https://github.com/PowerShell/PowerShell/blob/master/LICENSE.txt",
      },
      mb: 115,
      parts: [
        {
          url: github("PowerShell/PowerShell", "v7.7.1/PowerShell-7.7.1-win-x64.zip"),
          sha: "8f4c3878c8da9a5a599c23294fd585ab3c4269a4ec140cf18b7904cdca132a48",
          to: "pwsh",
        },
      ],
      path: ["pwsh"],
      env: { POWERSHELL_TELEMETRY_OPTOUT: "1" },
    },
    node: {
      title: "Node.js",
      what: "Node and npm, for web apps",
      version: NODE,
      licence: { name: "MIT", url: "https://github.com/nodejs/node/blob/main/LICENSE" },
      mb: 36,
      parts: [
        {
          url: `https://nodejs.org/dist/v${NODE}/node-v${NODE}-win-x64.zip`,
          sha: "1177b4137ba5adaa56354ae40f1080c7450e8ae09cecb47da459d1c52ac99f97",
          strip: true,
          to: "node",
        },
      ],
      path: ["node"],
    },
    bun: {
      title: "Bun",
      what: "JavaScript runtime and package manager",
      version: "1.5.0",
      licence: { name: "MIT", url: "https://bun.sh/docs/project/licensing" },
      mb: 82,
      parts: [
        {
          url: github("oven-sh/bun", "bun-v1.5.0/bun-windows-x64.zip"),
          sha: "a0d14cdac6a3b97cb232fa0786fd371f2634241067e3e6b7f0ed73dcb3054511",
          strip: true,
          to: "bun",
        },
      ],
      path: ["bun"],
    },
    deno: {
      title: "Deno",
      what: "JavaScript and TypeScript runtime",
      version: "2.9.10",
      licence: { name: "MIT", url: "https://github.com/denoland/deno/blob/main/LICENSE.md" },
      mb: 44,
      parts: [
        {
          url: github("denoland/deno", "v2.9.10/deno-x86_64-pc-windows-msvc.zip"),
          sha: "a450f28de01bcad49005eb4a1963883e871c19a0a1f642292882e5d079f3482d",
          to: "deno",
        },
      ],
      path: ["deno"],
    },
    python: {
      title: "Python",
      what: "Python 3.13 with pip, and uv",
      version: "3.13.18, uv 0.14.0",
      licence: { name: "PSF 2.0; uv: MIT", url: "https://docs.python.org/3/license.html" },
      mb: 64,
      parts: [
        {
          url: github(
            "astral-sh/python-build-standalone",
            "20261215/cpython-3.13.18%2B20261215-x86_64-pc-windows-msvc-install_only.tar.gz",
          ),
          sha: "92289fa6f7d1a60d0f2d16518af4e18061a6a2f9408876ff8b74a7c7e87c212b",
          strip: true,
          to: "python",
        },
        {
          url: github("astral-sh/uv", "0.14.0/uv-x86_64-pc-windows-msvc.zip"),
          sha: "4599e5fcab7f4eb1c1524c2ead0a95f825971b5d32015cdc22477193b4b7e27f",
          to: "uv",
        },
      ],
      path: ["python", "python/Scripts", "uv"],
    },
    go: {
      title: "Go",
      what: "Go toolchain, without a C compiler",
      version: "1.27.5",
      licence: { name: "BSD 3-Clause", url: "https://go.dev/LICENSE" },
      mb: 79,
      parts: [
        {
          url: "https://go.dev/dl/go1.27.5.windows-amd64.zip",
          sha: "d32fac0b088b92c35df5c230fd5e8a71f3b68c5196c5c53dd349cbcb989e1847",
          strip: true,
          to: "go",
        },
      ],
      path: ["go/bin"],
      env: { GOROOT: "${tool:go}/go", GOTOOLCHAIN: "local" },
    },
    jdk: {
      title: "Java 17",
      what: "Eclipse Temurin JDK",
      version: "17.0.21.1",
      licence: TEMURIN,
      mb: 191,
      parts: [JDK17],
      path: ["bin"],
      env: { JAVA_HOME: "${tool:jdk}" },
    },
    jdk21: {
      title: "Java 21",
      what: "Eclipse Temurin JDK",
      version: "21.0.13.1",
      licence: TEMURIN,
      mb: 205,
      parts: [
        {
          url: github(
            "adoptium/temurin21-binaries",
            "jdk-21.0.13.1%2B2/OpenJDK21U-jdk_x64_windows_hotspot_21.0.13.1_2.zip",
          ),
          sha: "bbebea1469996b276683c9299c227b294f85c847039c82633218186a4ad4fbf2",
          strip: true,
        },
      ],
      path: ["bin"],
      env: { JAVA_HOME: "${tool:jdk21}" },
    },
    gradle: {
      title: "Gradle",
      what: "For projects without a Gradle wrapper. Needs a Java pack",
      version: "9.9.4",
      licence: { name: "Apache 2.0", url: "https://github.com/gradle/gradle/blob/master/LICENSE" },
      mb: 135,
      parts: [
        {
          url: "https://services.gradle.org/distributions/gradle-9.9.4-bin.zip",
          sha: "b2e9488498a2495d12f499d55c9a16fc48b1961ef051d384e13276e333de9f9b",
          strip: true,
          to: "gradle",
        },
      ],
      path: ["gradle/bin"],
    },
    // SHA-256 of files whose SHA-1 matched Google's repository2-3.xml. All are under the same terms.
    android: {
      title: "Android",
      what: "SDK 36, build-tools 35.0.0, NDK 27.2, adb and Java 17. No emulator",
      version: "SDK 36, build-tools 35.0.0, NDK 27.2.12479018, JDK 17",
      licence: { name: "Android SDK License", url: ANDROID_TERMS.url },
      terms: ANDROID_TERMS,
      mb: 1260,
      parts: [
        { ...JDK17, to: "jdk" },
        {
          url: `${GOOGLE}/platform-36_r02.zip`,
          sha: "37607369a28c5b640b3a7998868d45898ebcb777565a0e85f9acf36f29631d2e",
          strip: true,
          to: "sdk/platforms/android-36",
        },
        {
          url: `${GOOGLE}/build-tools_r35_windows.zip`,
          sha: "5753c679a1b90bcf6fbc9945a2ce39dfb9e74f1df0831a1e1866ae5b594326f0",
          strip: true,
          to: "sdk/build-tools/35.0.0",
        },
        {
          url: `${GOOGLE}/android-ndk-r27c-windows.zip`,
          sha: "27e49f11e0cee5800983d8af8f4acd5bf09987aa6f790d4439dda9f3643d2494",
          strip: true,
          to: "sdk/ndk/27.2.12479018",
        },
        {
          url: `${GOOGLE}/commandlinetools-win-13114758_latest.zip`,
          sha: "98b565cb657b012dae6794cefc0f66ae1efb4690c699b78a614b4a6a3505b003",
          strip: true,
          to: "sdk/cmdline-tools/latest",
        },
        {
          url: `${GOOGLE}/platform-tools_r37.0.3-win.zip`,
          sha: "89d108360a3bf2924d3bea837239edaccc22fd6ff5befd3787c4348a9fe4f09d",
          strip: true,
          to: "sdk/platform-tools",
        },
      ],
      // What `sdkmanager --licenses` writes for android-sdk-license, the only one these need.
      files: {
        "sdk/licenses/android-sdk-license": "\n24333f8a63b6825ea9c5514f83c2829b004d1fee",
      },
      path: ["jdk/bin", "sdk/cmdline-tools/latest/bin", "sdk/platform-tools"],
      env: {
        JAVA_HOME: "${tool:android}/jdk",
        ANDROID_HOME: "${tool:android}/sdk",
        ANDROID_SDK_ROOT: "${tool:android}/sdk",
        ANDROID_NDK_HOME: "${tool:android}/sdk/ndk/27.2.12479018",
        NDK_HOME: "${tool:android}/sdk/ndk/27.2.12479018",
      },
    },
    dotnet: {
      title: ".NET 10",
      what: "SDK for C#, with ASP.NET and Windows desktop apps",
      version: "10.0.405",
      licence: { name: "MIT, and Microsoft's for some files", url: DOTNET_TERMS.url },
      terms: DOTNET_TERMS,
      mb: 303,
      parts: [
        {
          url: "https://builds.dotnet.microsoft.com/dotnet/Sdk/10.0.405/dotnet-sdk-10.0.405-win-x64.zip",
          sha: "d88229e853e254122027af63a802d62bbc70e3e83779b1a7adfebb00def9c794",
          to: "dotnet",
        },
      ],
      path: ["dotnet"],
      env: {
        DOTNET_ROOT: "${tool:dotnet}/dotnet",
        DOTNET_CLI_TELEMETRY_OPTOUT: "1",
        DOTNET_NOLOGO: "1",
      },
    },
    cpp: {
      title: "C and C++",
      what: "Clang (llvm-mingw), CMake and Ninja. For programs that don't need Visual Studio",
      version: "llvm-mingw 20261215, CMake 4.5.2, Ninja 1.13.2",
      licence: {
        name: "Apache 2.0 with LLVM exception; CMake: BSD 3-Clause; Ninja: Apache 2.0",
        url: "https://github.com/mstorsjo/llvm-mingw/blob/master/LICENSE.txt",
      },
      mb: 248,
      parts: [
        {
          url: github("mstorsjo/llvm-mingw", "20261215/llvm-mingw-20261215-ucrt-x86_64.zip"),
          sha: "3a8a99a53ba23f48e8f9c41214e3170a97aeb1b0b7d9dd2eb4e2c514669a2797",
          strip: true,
          to: "llvm",
        },
        {
          url: github("Kitware/CMake", "v4.5.2/cmake-4.5.2-windows-x86_64.zip"),
          sha: "146cb18047db605762c0ac1297fc52236d6d03ac0b866a40bbd680534d96d01d",
          strip: true,
          to: "cmake",
        },
        {
          url: github("ninja-build/ninja", "v1.13.2/ninja-win.zip"),
          sha: "07fc8261b42b20e71d1720b39068c2e14ffcee6396b76fb7a795fb460b78dc65",
          to: "ninja",
        },
      ],
      drop: ["cmake/doc", "cmake/man"],
      path: ["llvm/bin", "cmake/bin", "ninja"],
      env: { CC: "clang", CXX: "clang++", CMAKE_GENERATOR: "Ninja" },
    },
    zig: {
      title: "Zig",
      what: "Zig, which also compiles C for other systems",
      version: "0.17.1",
      licence: { name: "MIT", url: "https://ziglang.org/download/" },
      mb: 100,
      parts: [
        {
          url: "https://ziglang.org/download/0.17.1/zig-x86_64-windows-0.17.1.zip",
          sha: "b03f477a1943673e02aca0f570e8030dffd536ce1f45cbc4d3326ec31159562e",
          strip: true,
          to: "zig",
        },
      ],
      path: ["zig"],
    },
  },
  // For tests on this host.
  linux: {
    "github-runner": {
      title: "GitHub Actions runner",
      what: "Needed for every GitHub job",
      version: RUNNER,
      licence: { name: "MIT", url: "https://github.com/actions/runner/blob/main/LICENSE" },
      mb: 210,
      parts: [
        {
          url: github("actions/runner", `v${RUNNER}/actions-runner-linux-x64-${RUNNER}.tar.gz`),
          sha: "54f810059f43463d2caf9d57fec2fc04fab8f57fd207c6d77be57ff7f07ba11f",
        },
      ],
    },
    node: {
      title: "Node.js",
      what: "Node and npm, for web apps",
      version: NODE,
      licence: { name: "MIT", url: "https://github.com/nodejs/node/blob/main/LICENSE" },
      mb: 31,
      parts: [
        {
          url: `https://nodejs.org/dist/v${NODE}/node-v${NODE}-linux-x64.tar.xz`,
          sha: "d60acfe00a2932254bb0ad20e01b0d74397a0875595de719654b214f4b03f307",
          strip: true,
        },
      ],
      path: ["bin"],
    },
  },
};
