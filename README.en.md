# Orkestra

[Türkçe](README.md)

An AI workspace for Windows: your projects, real terminals, working copies and agent programs in one place. Orkestra opens the official programs (`claude`, `codex`, `gemini`) with your own account; it does not read or move your credentials.

![Orkestra main screen](docs/gorsel/ana-ekran.png)

> Status: 0.1.0, early version. Tested on Windows only. The Codex and Gemini definitions have not been tried with the real programs yet.

## What it does

- **Terminals and projects:** every agent runs in a real Windows terminal. The core and the terminals keep running after the window closes.
- **Agent tree and helpers:** the main session, helpers and sub agents in one list, with state, duration and remaining quota.
- **Shared decisions:** models debate a question, review a code diff together, or one model watches another session.
- **Local models:** Orkestra downloads the engine and the model and runs it on this computer.
- **Computer and browser control, scheduled jobs, web search.**
- **Images and PDF:** edits images from a sentence, reads and edits PDF files; the work stays on this computer.
- **Phone:** a paired phone opens the same interface.

A new installation starts with the core features only. Every other feature has one switch.

Every feature is a command in the **registry**. A button, the command line, the phone and an agent all call the same command, so an agent can find and run a feature by itself. The interface is available in Turkish and English; most documents are in Turkish.

## Install

There is no published release yet; build the installer from source (below). `Orkestra_<version>_x64-setup.exe` does not ask for administrator rights. It is not code signed, so Windows may show a warning the first time.

Data lives in `%APPDATA%\Orkestra` (change it with `ORKESTRA_HOME`). Uninstalling keeps it unless you tick the box that deletes application data.

## Build from source

You need Rust (MSVC toolchain, Microsoft C++ build tools and the Windows SDK), Node.js 24 and Git. If `rc.exe` from the Windows SDK is not on PATH, set the `RC` environment variable to its full path.

```powershell
cd ui; npm ci; cd ..
node scripts/paket.mjs --kuru    # shows the steps, writes nothing
node scripts/paket.mjs           # builds 8 programs and the installer in target/release/bundle/nsis/
```

## Tests

```powershell
cd ui; npm ci; npm run build; cd ..   # build the interface first: a core test loads it
cargo test --workspace
cd ui; npx vitest run
npm run e2e                      # end to end with the real core and Edge
```

Please use GitHub Issues for bug reports and suggestions.

Architecture: [docs/MIMARI.md](docs/MIMARI.md). Protocol: [docs/PROTOKOL.md](docs/PROTOKOL.md). Usage: [docs/KULLANIM.md](docs/KULLANIM.md).

## License

[MIT](LICENSE). Third party notices are in `LISANSLAR.txt` in the installation folder and in the app. Engines and models that Orkestra downloads carry their own licenses.
