# Install MeetingAssistant 0.2.0 preview

Use a Windows 11 x64 PC. This preview is unsigned. Only run a build from a trusted source, and follow your organization's software policies. If Windows blocks it, consult your administrator. Keep a separate authorized record of important meetings until the [open tests](TEST_REPORT.md) are complete.

## Install for the current Windows user

1. Finish any active recording, wait for saving to complete and quit MeetingAssistant from the tray. If upgrading, keep your existing data folders. Open **MeetingAssistant_0.2.0_x64-setup.exe** from the release folder.
2. Follow the setup wizard. It includes the local recognition worker, required Visual C++ runtime libraries and an offline WebView2 installer. Launch **MeetingAssistant** from Start.
3. In **Models**, check the selected model. Base needs about 148 MB and Small about 488 MB. The GPU package includes a second local worker that uses the installed Vulkan driver when available. Keep the default GPU option enabled to try it. On a new PC, use **Download** and wait for verification. This one-time download requires internet access. The installer contains no speech models. No paid API, account or coding tools are required.
4. In **Settings**, review the storage folder and select a microphone and speaker or headset. Confirm the actual sources before each session. Other sounds playing on the selected output may also be recorded. Follow the [user guide](USER_GUIDE.md) for authorized testing and recording.

## Portable option

If WebView2 is already installed, use **Extract All** on **MeetingAssistant-portable-x64.zip** and open **MeetingAssistant.exe** inside the extracted folder. Keep the worker and DLLs alongside the app. The portable build and installed build use the same Windows user's library. Moving the portable folder does not move recordings.

## Space and removal

Allow about 488 MB for Small, 1.53 GB for Medium or 1.62 GB for Large V3 Turbo, plus free space for the installation and about 230 MB per hour of audio. The app stores data under `%LOCALAPPDATA%\MeetingAssistant` by default. For an offline meeting, finish model setup first.

To remove the installed program, use Windows **Settings → Apps → Installed apps**. Review saved recordings, exports, settings and model files separately. Do not assume uninstalling erases them. On evaluation systems, model files may also be linked from Temp/Evaluation and temporary test profiles. These links share disk space until the last link is removed.

The packaged application has been tested after extraction. A full install and uninstall on a fresh PC remains to be tested.
