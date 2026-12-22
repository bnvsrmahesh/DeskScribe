# Third-party software

The [dependency inventory](docs/dependency-licenses.csv) lists package names, versions and declared licenses from the Windows Rust dependency graph (308 entries) and npm lockfile (185 entries). Counts include build and development dependencies. Consult the locked versions and upstream notices when preparing a redistribution.

| Component | Role | License information |
|---|---|---|
| Tauri and plugins | Windows shell and integration | See individual declarations in the inventory and [Tauri](https://github.com/tauri-apps/tauri) |
| React, TypeScript, Vite, Tailwind CSS and Lucide | User interface and build | See individual packages in the inventory |
| wasapi, rusqlite and whisper-rs | Windows audio, database access and recognition | See Rust inventory |
| [SQLite](https://sqlite.org/copyright.html) | Bundled local database engine | Public domain declaration |
| [whisper.cpp](https://github.com/ggml-org/whisper.cpp) and [Whisper](https://github.com/openai/whisper) | Recognition engine and downloadable models | MIT license texts and upstream notices apply. Model files are supplied separately through the [model catalog](src-tauri/src/models.rs) |
| Microsoft Visual C++ and WebView2 | Windows runtime components | Review [Visual C++ redistribution](https://learn.microsoft.com/en-us/cpp/windows/redistributing-visual-cpp-files?view=msvc-170) and [WebView2 distribution](https://learn.microsoft.com/en-us/microsoft-edge/webview2/concepts/distribution) terms for the specific binaries |
| NSIS | Windows setup | [Installer and plugin licensing](https://nsis.sourceforge.io/License) |

This is an engineering inventory for a local preview. Before distribution, verify the exact linked and bundled components, collect applicable license texts and notices, review source availability obligations including MPL-2.0 declarations and confirm Microsoft redistribution rights. No application license has been selected. No source or media from the reference application was incorporated.
