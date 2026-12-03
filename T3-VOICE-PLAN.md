# Plan: codex-voice's voice-first mode in T3 Code

Goal: in T3 Code (pingdotgg/t3code), talk to the agent hands-free, have its
answers read aloud, and answer its approval prompts by voice, the way
`codex-voice` does in the terminal.

Based on T3 Code at `e668e614` (cloned to `~/Documents/Projects/t3code`). Paths
below are in that repository.

## Where the work lives: a fork

- T3 Code does not take feature PRs from outside its team
  ([CONTRIBUTING.md](https://github.com/pingdotgg/t3code/blob/main/CONTRIBUTING.md)):
  "We are explicitly NOT INTERESTED in new feature addition PRs". Ideas go in
  their Ideas discussions.
- Hands-free sending also reverses one of their design rules.
  `docs/internals/voice-input.md` says transcription "does not submit an agent
  turn". The fork changes that rule, but only while hands-free mode is on.
- So: fork to your GitHub account, work on a `voice-first` branch, one PR per
  phase into the fork's `main`, and pull in upstream regularly. T3 Code changes
  daily, so keep new code in new files and limit edits to existing files to
  small hooks. That keeps each merge from upstream to minutes.
- Optional: post an Ideas discussion upstream with a demo once phases 1 to 3
  work.

## What T3 Code already has, and what it lacks

| Piece | In T3 Code today | Needed |
|---|---|---|
| Speech to text | Yes: local models (transcribe-cpp) or cloud, streamed while you talk, with a choice of microphones and languages. Silero only trims silence. | Nothing. Our Whisper server isn't needed. |
| Ending a recording | Only by hand (button, `mod+shift+d`) or the 5-minute cap | Stop automatically when you pause |
| Sending | You send. Pressing Enter while dictating already sends once the text is in (`submitAfterDictation`, `apps/web/src/speech/useEnvironmentSpeechInput.ts:303`). | Countdown, then send, then listen again |
| Approval prompts | Buttons: Approve and Decline, with "Always allow this session" and Cancel in a menu. Options have a decision and a label but no letter keys (`packages/contracts/src/providerPolicy.ts:72`). | Answer them by voice, with "confirm" for anything that grants |
| Agent questions with choices | Number keys 1 to 9 pick an option (`apps/web/src/components/chat/ComposerPendingUserInputPanel.tsx:170`) | Pick by voice |
| Reading answers aloud | Nothing. A sound and a desktop notification play when a turn finishes (`apps/web/src/components/ThreadNotificationCoordinator.tsx:133`). | Text to speech (Kokoro), a summary of the answer, playback |

## Phase 1: spoken approvals and choices (1.5 to 2 days)

This is the smallest phase and works with T3's existing push-to-talk dictation,
so it pays off before hands-free mode exists.

1. **Matcher.** New `packages/client-runtime/src/state/voiceRequests.ts` with
   tests beside it, shared by web and mobile. It's a TypeScript port of our
   `voice_approval.rs`:
   - Decision words: "approve", "yes", "go ahead" → `accept`; "always allow",
     "approve for this session" → `acceptForSession`/`acceptAlways`, whichever
     the prompt offers; "no", "deny", "decline" → `decline`; "stop", "cancel"
     → `cancel`.
   - Option labels, matched as before: the whole label, the label without its
     yes/no, or three or more words in a row. An answer that fits two options
     picks neither.
   - Numbers and ordinals ("option 2", "the second one") for agent questions,
     which are numbered on screen.
   - Negations and hedges ("don't approve", "maybe") never match.
2. **Confirm step.** Pending state is keyed by `requestId`. A refusal applies at
   once. Anything that grants waits for "confirm". Any other utterance, or the
   prompt closing, drops the pending grant.
3. **Wiring (web).** When a recording finishes while the open thread has a
   pending approval or question, its transcript goes to the matcher first.
   - If it matches, it never reaches the draft. It calls `onRespondToApproval`
     or `onSelectActivePendingUserInputOption` from
     `apps/web/src/components/chat/usePendingThreadRequests.ts`.
   - The hook is a transform step in the shared voice controller
     (`packages/client-runtime/src/voice-input/controller.ts`, before the
     transcript is committed, near its `postProcess` step at :631).
   - No server changes: the existing `runtime-request.respond` command already
     carries the decision.
4. **Feedback.** A short toast ("Approve? Say confirm.", "Declined."). Spoken
   feedback comes in phase 3.
5. Agents must not reach this through MCP. `t3_pending_request` already refuses
   approvals, so leave it alone.

Locked: T3's approval buttons have no numbers or letters, so approvals are
answered by word and label only. "Option 4" applies to agent questions, which
are numbered on screen.

## Phase 2: hands-free mode (3 to 4 days)

1. **Setting.** Client settings in `packages/contracts/src/settings.ts`:
   - `voiceHandsFree` (off by default), modelled on `speechStreaming` at :576
     and its patch key at :2128.
   - `voiceSendDelaySeconds` (default 5).
   - A switch in `apps/web/src/components/settings/VoiceSettingsPanel.tsx` and
     an entry in `settingsSearch.ts`.
2. **End of utterance.** In `apps/web/src/speech/voiceInputSession.ts`, watch the
   mic level the worklet already reports about 20 times a second (`onLevel`,
   :163). After speech, about one second of quiet calls `controller.stop()`, the
   same call the 5-minute cap makes at :164. The silence threshold and length go
   in a small pure function with tests.
3. **Held message and countdown.** In `useEnvironmentSpeechInput.ts`:
   - After the transcript is committed, start a countdown and show "Sending in
     5s" in the voice pill (`VoiceInputPill.tsx` / `ComposerSpeechButton.tsx`).
   - When the countdown ends, send through the composer's normal submit
     (`submitComposerRef`, `ChatComposer.tsx:2187`), then start listening again.
   - Talking again pauses the countdown, and the new words join the message.
   - "Send" sends now. "Cancel" or "never mind" clears what voice added (port
     `held_input_command`).
   - Escape stops hands-free mode.
4. **Order for each utterance:** approval or question answer (phase 1), then
   send/cancel, then the message.
5. **Risks to measure early:**
   - Restarting after each utterance repeats the mic, audio and socket setup. If
     the gap is noticeable, keep the mic open and restart only the transcription
     stream.
   - Sending while the next recording is already running takes the
     "send after dictation" path, which stops that recording first. Send only
     when idle, or cancel an empty recording before sending.
   - Background noise. Lower latency and better robustness come from detecting
     the end of speech on the server with Silero (a new stream event). That's a
     later step: it touches the contracts, the native worker, `SpeechService`
     and `stream.ts`.
   - Consent rules stay exactly as they are. Hands-free mode needs the same
     audio grant as dictation.

## Phase 3: spoken answers (3 to 4 days)

1. **Server text-to-speech service.** New `apps/server/src/speech/TextToSpeech.ts`
   next to `CloudSpeech.ts`. It calls a voice provider through the registry
   from phase 3b. The first adapter is OpenAI-compatible
   `POST /v1/audio/speech`, which covers Kokoro and OpenAI.
   - The route is `POST /api/voice/speak {text}` in the voice HTTP API
     (`packages/contracts/src/environmentHttp.ts:844`, handler in
     `apps/server/src/speech/http.ts`), with the same scope checks as
     transcription. It returns WAV, streamed as in
     `apps/server/src/assets/sourceControlMediaResponse.ts`.
   - Server settings hold the URL (default `http://127.0.0.1:8880`) and the
     voice (default `af_heart`).
   - It runs on the server, not in the browser, because T3 clients can be on
     another machine. There, `127.0.0.1` would mean the phone or the remote
     browser. A browser call would also hit mixed-content and CORS errors.
   - Test it against a fake HTTP server.
2. **Kokoro.** Reuse our `codex-rs/local-voice/helpers/kokoro_server.py` as is:
   it already speaks that API. To start, run it yourself or from a launcher
   script. Having T3's server start it is a later step.
3. **Summary.** A pure function in client-runtime, ported from our
   `speak_local_voice_answer`:
   - Skip code blocks, take the first two sentences, and end with "Details are
     on screen."
   - Source text: the turn's final answer, `assistant_message` with phase
     `final_answer`, read via `assistantMessageId` and `assistantMessageTextAtom`
     (`packages/client-runtime/src/state/threadDetail.ts:642`).
4. **Trigger.** Speak where the completion sound plays
   (`ThreadNotificationCoordinator.present`, kind `completion`).
   - Only for the thread on screen, whose text is already loaded. Background
     threads would need an extra fetch; leave them for later.
   - Play through the notification audio context in
     `apps/web/src/threadNotifications.ts`. It needs one click to unlock; the
     mic button counts.
5. **Setting.** `speakAnswers`: on, as in codex-voice. The switch sits next to
   hands-free mode.
6. **Echo.** Pause hands-free listening while an answer plays, then resume.
   Speech that comes back while it plays is dropped, so Kokoro's own voice isn't
   sent as a prompt.
7. **Spoken feedback** for phase 1 ("Approve run cargo test? Say confirm.")
   goes through the same service.

## Phase 3b: switch to any API voice model (3 to 4 days)

At any moment, switch the voice models in use: local, or any API service, for
speech-to-text and text-to-speech. Design: section 14 of `T3-VOICE-LOOP.md`.

1. **Provider registry on the server** (`apps/server/src/speech/providers/`).
   - The first adapter is OpenAI-compatible (base URL, model, key), which
     covers OpenAI, Groq, Mistral, Together, local Whisper and Kokoro servers.
   - T3's existing `openai`, `xai` and `openrouter` transcription providers
     become built-in entries, keeping their saved keys and grants.
   - Keys stay on the server, stored like `cloudSpeechCredentials`.
2. **Voice profiles:** a speech-to-text plus text-to-speech pair. Choose one
   from the voice pill, the command palette, a cycle shortcut or settings, and
   mark one as fallback.
3. **Switching in the loop:** accepted any time, applied at a safe point. It
   never splits an utterance or a spoken clip. A held message and open
   requests carry over.
4. **Consent:**
   - The audio grant gains a `custom` cloud destination naming the provider
     and model.
   - Sending answer text to a cloud voice gets its own grant.
   - A failure never silently moves to another cloud provider.
5. **Tests:** adapters against a fake HTTP server; reducer switch rows and
   invariants I10–I13.

Each native adapter for a service that isn't OpenAI-compatible (ElevenLabs,
Google, Deepgram) adds about half a day to a day. Live voice services (OpenAI
realtime, Gemini Live), used only for transcription and speaking our text,
add 3 to 5 days. Both are optional.

## Phase 4: the rest of T3's "every surface" rules (2 to 3 days)

- **Translations:**
  - New text in every web and mobile locale: `vp run i18n:generate`, then
    translate, then `vp run i18n:check`.
  - Marketing site strings in `apps/marketing/src/i18n`.
- **Docs:**
  - A "Hands-free voice" section in `docs/user/voice-input.md`.
  - Amend the "never submits" paragraph in `docs/internals/voice-input.md`.
- **Keyboard shortcut and command palette entry** to toggle hands-free mode.
- **Checks:**
  - `vp test run <files>` while working, `vp run check:changed` before each PR.
  - One manual pass in the real app using the free "Replay (dev)" provider,
    then a real Claude turn on Haiku.
  - A live test with your microphone and Kokoro on this Mac.

## Phase 5 (optional): the phone app (1 to 2 weeks)

The matcher, confirm step and summary are already shared through
client-runtime. The phone app records a file per utterance and has no
streaming.

It needs:
- An end-of-speech detector on its 80 ms level readings
  (`apps/mobile/src/features/voice-input/voiceInputSession.ts`).
- The countdown UI.
- Playback with expo-audio (`usePlaybackAudioPlayer.ts`).

Test it on a simulator and a real phone.

## Effort and order

| Phase | Days | Works on its own? |
|---|---|---|
| 1. Spoken approvals and choices | 1.5–2 | Yes, with today's push-to-talk |
| 2. Hands-free mode | 3–4 | Yes |
| 3. Spoken answers | 3–4 | Yes; best with phase 2 |
| 3b. Switch to any API voice model | 3–4 | Yes; needs phase 3 for voices |
| 4. Translations, docs, shortcut, checks | 2–3 | Finishes 1–3b |
| Desktop app and website total | **13–17 working days (about 3–3.5 weeks)** | |
| Native adapters (optional) | +0.5–1 each | |
| Live voice services (optional) | +3–5 | |
| 5. Phone app | +5–10 | |

Add about an hour a week for pulling in upstream changes.

What carries over from codex-voice: the behaviour, the word lists, the tests
(as a checklist to rebuild in TypeScript) and the Kokoro server. The Rust code
itself doesn't.

## Decisions before starting

The architecture is locked: see `T3-VOICE-LOOP.md`, sections 12 and 15.
Items 1 and 4 are still yours; they are about publishing, not design.


1. Fork `pingdotgg/t3code` to your GitHub account. This creates a public repo
   under your name.
2. ~~Approvals by number~~ Locked: word and label only, no numbered buttons.
3. ~~Spoken answers~~ Locked: on by default.
4. Post an Ideas discussion upstream after phase 3, or keep it to the fork.
