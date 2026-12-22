# User guide

## Before the first meeting

1. Open **Models**. Choose a verified local model. Start with Small on memory-constrained PCs. Download and then select the model if needed. Check remaining disk space. Repeating a failed transfer retries the download. You can remove unused models.
2. Open **Settings**. Select the microphone and the speaker or headset actually used by the meeting. A meeting app can override the Windows default. Choose English, another supported language or automatic detection.
3. With permission, use **Test devices** for up to ten seconds. Speak and play a suitable sound through the selected output. Check both meters. Testing does not save audio.
4. Check consent and recording policy. Silence notifications or route other programs to another output. Headphones reduce echo. Bluetooth profile changes can affect quality.

## Change the speech model

Open **Models** directly, or choose **Settings → Whisper model**. Click **Use model** beside an installed model. Look for **Selected** next to its name. If a model is missing, click **Download** first. You can select Small, Medium, Large V3 Turbo or the smaller Q5 version of Turbo. The Q5 variant was not benchmarked.

The selection persists across restarts. A job already processing keeps its model. Jobs waiting in the queue use the selected model when they start. Existing transcripts stay unchanged. To process one again, open it in History and click **Retranscribe** while its audio is still available. Export any important corrections first, since the new transcript becomes the current version.

## Record

Click **Start recording** deliberately. Minimize normally. The clock counts saved audio only. Pause for private discussion, then resume deliberately. Stop and save closes both tracks before processing. Discard removes the current recording after confirmation.

**Closing the window during a recording keeps it running.** Once you have confirmed Start recording, the X button hides MeetingAssistant in the Windows notification area. A red circle indicates an active session. Paused sessions remain paused and show an amber pause icon. To reopen, expand the hidden icons by the clock and choose **Open MeetingAssistant** from the tray menu, launch the same app again, or use the restore shortcut. Choose **Stop and save** on Home to finish. Tray **Quit** still prompts during a recording. Cancel leaves recording unchanged.

Closing the window does not prevent Windows from locking, sleeping or shutting down. A lock pauses capture and requires a deliberate resume. Low storage, loss of both devices or a power event may interrupt the session. A new warning can bring the window back into view.

If one source disconnects, the other keeps recording. Reconnect the device or use **Refresh devices**, choose a microphone or computer output and confirm **Switch source**. A live switch keeps the old device until the replacement starts. A paused switch takes effect on resume. Check the meter after switching. This selection applies to this recording only. Changing the output here does not redirect the meeting app's sound.

A gap warning identifies the source, time and estimated missing duration in milliseconds when measurable. A Windows discontinuity without confirmed loss may occur during silence. Check playback around the marked time. The app cannot reconstruct missing words.

| Default shortcut | Action |
|---|---|
| Ctrl + Alt + R | Review and start, or stop and save |
| Ctrl + Alt + P | Pause or resume |
| Ctrl + Alt + M | Restore the window |
| Ctrl + Alt + O | Open today’s folder |
| Ctrl + Alt + T | Open the latest completed transcript |

Edit shortcuts in Settings. Leave a field empty to disable it. If registration fails, try another combination.

## Open a meeting

On Home under **Today’s recordings**, choose **Open recording** to play the audio and review the transcript. **Open folder** opens that meeting’s dated folder in Windows File Explorer. The same actions appear in History. Queue labels the per-meeting folder button **Meeting folder** to distinguish it from the current recording destination.

## Review and share

Use **Queue** to see progress or retry. Jobs wait for an installed model. By default a new recording pauses transcription. Stop recording to resume automatically at the last complete 28-second chunk. The unfinished chunk is processed again. Changing the language, model or source file can invalidate saved work. Enable **Settings → Transcribe while recording** only if capture stays reliable under load.

**Settings → Use GPU when available** tries local Vulkan acceleration for new jobs when the GPU worker and driver are present. If the worker fails, processing retries on the CPU. Turn it off to force CPU processing. The Queue shows the worker in use. Base is a lighter model option for CPU machines. The separate **AI model setup** preview is inactive and sends nothing.

In **History**, expand a date, search by word or title, and click a meeting. Use the audio player or select a timestamp. “Me” means microphone and “Remote Participants” means computer output. These labels do not identify people.

Use **Edit transcript** to correct text or source labels. Save corrections, or show the original. Export to a new TXT or Markdown filename in a private folder. Copy only content you are allowed to share. **Copy for ChatGPT** shows the exact prompt and selected text, or the whole transcript if nothing is selected. Cancel to leave the clipboard alone. Confirm to copy and paste manually. No automatic submission occurs. Other applications can read clipboard contents.

## Manage storage

Audio uses about 230 MB per hour. Change the destination for future recordings under **Settings → Change folder**. In **Queue**, **Open recording folder** opens the current destination. **Meeting folder** next to a meeting opens its original dated subfolder. Existing files stay in place. Keep older locations accessible.

In **Audio files**, choose **Delete audio** for a completed meeting to keep the transcript and remove its WAV. Playback and retranscription then become unavailable. Deleting a whole meeting also removes its managed files and history. External exports remain separate.

**Settings → Audio retention** defaults to keeping audio. Old review reminders stay manual. Choose 30, 90 or 180 days to preview eligible recordings. Confirming permanently deletes available completed audio that old, including in earlier recording folders. Age is measured from the recording start. The app checks again at startup and about once a minute while idle. Pending or failed jobs stay protected. An old recording can qualify as soon as its transcript completes. Choose **Keep forever** to stop future automatic cleanup.

After an interruption, reopen the app and check History. Review repaired audio before requesting transcription. If disk space is low, free space on both the recording and application drives. Preserve any partial files if repair fails. An interrupted, confirmed deletion will be retried on startup when the folder is accessible. The transcript stays editable after **Remove audio**.

