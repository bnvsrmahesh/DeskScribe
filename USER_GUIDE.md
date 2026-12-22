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

After a device loss, check the warning. The working track continues. Reconnect the same device. If both fail, check connections before resuming. If changing devices, save and begin a new recording. Do not assume a silent meter means the meeting is silent.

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

Use **Queue** to see progress or retry. Jobs wait for an installed model. Starting a recording can interrupt recognition and require a fresh pass. In **History**, expand a date, search by word or title, and click a meeting. Use the audio player or select a timestamp. “Me” means microphone and “Remote Participants” means computer output. These labels do not identify people.

Use **Edit transcript** to correct text or source labels. Save corrections, or show the original. Export to a new TXT or Markdown filename in a private folder. Copy only content you are allowed to share. **Copy for ChatGPT** shows the exact prompt and selected text, or the whole transcript if nothing is selected. Cancel to leave the clipboard alone. Confirm to copy and paste manually. No automatic submission occurs. Other applications can read clipboard contents.

## Manage storage

Audio uses about 230 MB per hour. Change the destination for future recordings under **Settings → Change folder**. In **Queue**, **Open recording folder** opens the current destination. **Meeting folder** next to a meeting opens its original dated subfolder. Existing files stay in place. Keep older locations accessible.

Removing audio prevents playback and retranscription. Deleting a meeting removes its managed files and history. Keep any required copies securely before deleting. External exports remain separate.

After an interruption, reopen the app and check History. Review repaired audio before requesting transcription. If disk space is low, free space on both the recording and application drives. Preserve any partial files if repair fails. An interrupted, confirmed deletion will be retried on startup when the folder is accessible. The transcript stays editable after **Remove audio**.

