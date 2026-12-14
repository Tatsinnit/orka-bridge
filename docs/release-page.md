<!-- App release drafts use this file as their text. Update "New in this release" in each version PR. -->
Bridge runs an AI agent on your own computer and checks its answer with a test. It sets up a small Linux VM with [Orka](https://github.com/orka-agents/orka) inside, so you don't install Kubernetes, Docker or Orka. This is a preview for Apple-silicon Macs (macOS 13 or later) and Windows 10 or 11 on x64.

**Download one file:** `bridge-macos-arm64.tar.gz` for a Mac, or `bridge-windows-x64.zip` for Windows. You don't need `bridge-windows-runtime-source.zip` (about 900 MB): it's the source for the VM engine bundled in the Windows app, published for its license. Bridge downloads its VM image itself.

**Before you start**

- GitHub CLI, signed in to an account with Copilot (`gh auth login --hostname github.com`). Bridge copies this sign-in into its VM, so use an account you're comfortable sharing with it.
- Mac: if GitHub CLI isn't installed, download and open the `.pkg` from the [GitHub CLI releases page](https://github.com/cli/cli/releases/latest). If macOS can't verify it, choose Open Anyway in Privacy & Security.
- 16 GB of memory recommended; the VM uses 6 GB.
- Windows: turn on **Windows Hypervisor Platform** in Turn Windows features on or off, and install the [WebView2 Runtime](https://developer.microsoft.com/microsoft-edge/webview2/) if it's missing.

**Install and first open.** The app isn't signed by a known developer, so your computer asks before opening it:

- Mac: open the download in Finder, move Bridge to Applications and open it. When macOS says it can't verify Bridge, open System Settings > Privacy & Security and choose Open Anyway.
- Windows: use Extract All and open `orka-bridge.exe` from the extracted folder. If SmartScreen says it protected your PC, choose More info, then Run anyway.

Follow the [setup guide](https://github.com/orka-agents/orka-bridge/blob/main/docs/preview.md) to set up your workspace and connect the AI.

**New in this release**

- When you first open v0.1.6 with a local workspace from v0.1.5, Bridge says your workspace uses different cluster files. Choose **Start a fresh workspace**, then confirm with **Start a fresh workspace**.
  Bridge keeps your agent files, test results and Send history. You lose the agents and tasks inside the old workspace, including task answers and conversations from Chat or Try a task. Running your tests again puts your agents back in the workspace.
  Bridge downloads the new workspace (about 1.3 GB on Mac and 1.1 GB on Windows). When it's ready, choose **Connect the AI** again.
- **Remove sign-in** now works: it clears the sign-in saved by Bridge without signing you out of GitHub CLI.
