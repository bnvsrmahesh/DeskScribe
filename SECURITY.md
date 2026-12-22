# Security and repository checks

Treat captured speech, labels, titles and clipboard contents as untrusted data. The bundled page runs with a local capability and a limited command dispatcher. Rust checks states, recording IDs, devices, model identifiers and storage paths. The only launched helpers are a fixed worker and Windows Explorer for selected folders. The program exposes no local web server. WebDriver is a separate development tool.

Run PowerShell 7 with Gitleaks on PATH. Run `pwsh -File scripts/privacy.test.ps1` and `pwsh -File scripts/privacy.ps1 -Mode Tree`. In an initialized Git repository, use `git config --local core.hooksPath .githooks` after reviewing the local hook. Run the same privacy command with `-Mode Staged` before committing and `-Mode History` after history exists. Inspect all release payloads with `-Mode Release -Directory <unpacked-directory>`. Review archive contents and raw binaries separately. Scans fail if Gitleaks is missing. They cannot detect every possible identity or secret.

Before any commit, check effective author and committer without printing values. Use a non-identifying alias and the GitHub-provided noreply email for the intended public account. Set user.name and user.email with repository-local Git configuration only after approval. Git environment overrides must also be reviewed. Never set a global identity for this project.

Treat a scanner finding as a release blocker. Stop distribution, remove the sensitive material, revoke any exposed credential and obtain owner agreement before any history rewrite. Do not upload private data to an issue tracker or third-party scanner. Validate the compiled app and installer after every release build, especially after changing native dependencies. Use a controlled test profile before distribution.

