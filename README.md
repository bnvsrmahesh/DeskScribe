# MeetingAssistant

A Windows 11 desktop recorder for authorized meetings. Capture a microphone and the selected computer output, then use local Whisper speech recognition to build a searchable history. No meeting login, API key, remote transcription or automatic sharing.

**Preview build.** Keep another authorized record of important calls until physical devices, long sessions and recovery have been validated. [Read the test report](TEST_REPORT.md) before relying on the app.

## Using the application

See the [installation guide](INSTALLATION.md) and [user guide](USER_GUIDE.md). After setup, core operation works offline. A selected output can contain notifications and other applications. The microphone can pick up nearby people. Obtain permission and check organizational policy.

## Development

For GPU packages, install the x64 Vulkan SDK, set `VULKAN_SDK` and use `pwsh -File scripts/build.ps1 -Gpu`. A short Windows checkout path helps MSBuild. The optional build produces a separate Vulkan worker and includes the regular CPU worker for fallback. Use the same feature set for verification as the package being shipped.

Use Windows 11 x64 with the MSVC Rust toolchain, Microsoft C++ Build Tools and Windows SDK, CMake, LLVM with libclang, WebView2, Node 22.12 or a compatible newer release, npm, PowerShell 7 and Gitleaks. Run `pwsh -File scripts/build.ps1` at the project root. The script installs locked JS dependencies, tests and packages the app. Use a clean build directory after changing native compiler flags. User data must stay outside this tree.

## Review

- [Product requirements](PRODUCT_REQUIREMENTS.md) · [Architecture](ARCHITECTURE.md) · [Implementation plan](IMPLEMENTATION_PLAN.md) · [Decisions](DECISIONS.md)
- [Priority tracker](PRIORITY_TRACKER.md) · [Superpowers log](SUPERPOWERS_EXECUTION_LOG.md) · [Research findings](RESEARCH_FINDINGS.md)
- [Indian English recognition](INDIAN_ENGLISH_RECOGNITION.md) · [Transcription pipeline](TRANSCRIPTION_PIPELINE.md) · [Audio preprocessing](AUDIO_PREPROCESSING.md) · [Performance report](PERFORMANCE_REPORT.md) · [Accuracy report](ACCURACY_REPORT.md)
- [Progress and limitations](PROGRESS.md) · [Model evaluation](MODEL_EVALUATION.md) · [Test report](TEST_REPORT.md)
- [Privacy](PRIVACY.md) · [Security](SECURITY.md) · [Privacy audit](PRIVACY_AUDIT.md) · [Third-party notices](THIRD_PARTY.md) · [Changelog](CHANGELOG.md)

No license for the application itself has been selected. Do not publish or distribute without reviewing licensing and release evidence.

