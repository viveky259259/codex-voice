# Loop engineering: the hands-free voice loop in T3 Code

Companion to `T3-VOICE-PLAN.md`. That plan says what to build in each phase.
This document designs the loop those phases add up to: listen, hold, send,
answer requests, speak, listen again. It covers the states, the events that
move between them, the timing, and the rules that keep the loop from doing
something you didn't say.

Based on T3 Code at `e668e614` and codex-voice at `0f56b73`. T3 paths are in
the t3code repository; `codex-rs/...` paths are in codex-voice. Revision 2:
section 13 lists what the agy review changed.

> **Status: locked, architecture v1, 23 November 2026.**
>
> Sections 1–14 and the diagram in `T3-VOICE-LOOP-ARCH.svg` are the agreed
> design. Section 15 says what is locked and how it can change.

## 1. What T3 gives the loop, and what it gets in the way of

### 1.1 Pieces the loop builds on

| Piece | Where | Use in the loop |
|---|---|---|
| Recorder phases: `idle → preparing → recording → transcribing → post-processing → idle/error` | `packages/client-runtime/src/voice-input/controller.ts:30-36` | One utterance = one controller run. The loop sits above it. |
| `stop()` only acts while recording. Its promise resolves after the transcript is committed **and** the mic is released (`finally … releaseResources()`). | `controller.ts:466`, `:696-699` | Ending an utterance. The loop waits for this promise before recording again. |
| `cancel()` returns nothing. While recording it starts `discardRecording` without awaiting it. In the error phase it also clears the stored retry recording. | `controller.ts:471`, `:476`, `:485` | Throwing away an empty recording. Needs a release promise (1.3). |
| A new recording is refused with `already-recording` while the previous one hasn't released the mic | `controller.ts:333-366` (`acquireSession`, `:224`; `released` promise, `:217`) | Why every restart waits for release (I3). |
| Cleanup (`postProcess`), then commit into the draft | `controller.ts:634`, `:686` | The new routing step goes before cleanup (section 5). |
| `draft-changed` happens only when the draft's owner changes or the draft disappears. Typing into the same draft is merged into the transcript instead. | `controller.ts:161-170` | Typing is detected by the loop itself, not from this error (I5). |
| Failed transcriptions are kept and transcribed again on the next start (`retryFailedRecording: true` on web) | `apps/web/src/speech/voiceInputSession.ts:201`; `controller.ts:370-378` | After a failure the loop cancels first, so the retry doesn't replay old audio as a new utterance. |
| Mic level, about 20 times a second: RMS × 4, capped at 1, smoothed (75 ms rise, 200 ms fall time constant) | `apps/web/src/speech/pcmWorklet.ts:64-75`, published by `onLevel` in `voiceInputSession.ts:163` | Detecting speech (section 4). |
| Live transcript preview (`SpeechStreamText`). Audio leaves the worklet in 500 ms chunks, so the first preview text is at least 500 ms in. | `onText`, `voiceInputSession.ts:165`; `pcmWorklet.ts:11` | Second sign of speech. It is too late for one-word answers, which rely on the level alone. |
| 5-minute cap, which calls `controller.stop()` | `onDurationLimit`, `voiceInputSession.ts:164` | The loop takes over this callback (1.3). |
| Meter-only capture (level, no audio sent) | `pcmWorklet.ts:79`, used by `MicrophoneTest.tsx:157` | Later: barge-in, pre-roll (section 9). |
| Answering requests: `onRespondToApproval`, `onSelectActivePendingUserInputOption`, `onAdvanceActivePendingUserInput`. Pending approvals and questions are **lists**. | `apps/web/src/components/chat/usePendingThreadRequests.ts:336`, `:352`, `:354`, `:531`, `:635` | Phase 1 matcher results go here. The loop tracks every open request, not just one. |
| Questions with several parts, `multiSelect`, and choice-only questions (`allowCustomAnswer === false`) | `ComposerPendingUserInputPanel.tsx:112`, `:134`; `ChatComposer.tsx:1200-1201` | Spoken "one and three", then "done". |
| `unlockNotificationAudio()` from a click | `apps/web/src/threadNotifications.ts:105` | Unlocks TTS playback too. The audio context itself is private (`:84`), so playback needs a new export. |
| The microphone is opened with `{ audio: true }`, or `{ audio: { deviceId } }` for a chosen mic. No explicit `echoCancellation`, so the browser default applies. | `apps/web/src/speech/requestMicrophone.ts:5` | Helps against echo, but the loop never relies on it (I4). |

### 1.2 Behaviour the loop has to work around

| T3 behaviour | Where | Consequence |
|---|---|---|
| A send while an approval is shown steers the turn and **declines the approvals on screen**. The comment says so; `followUpBehavior` is forced to `steer`, and the decline itself happens in the send path. | `apps/web/src/components/chat/ChatComposer.tsx:1190-1196`; `packages/contracts/src/settings.ts:525` | I1: never send on its own while a request is open. |
| The composer is **disabled** while the recorder is preparing, recording, transcribing or cleaning up (`freezesEditor`) | `apps/web/src/speech/useEnvironmentSpeechInput.ts:558`, `ChatComposer.tsx:3758` | A loop that is always recording would lock typing forever. Hands-free unfreezes it while nobody is speaking (1.3). |
| Send while recording goes through "send after dictation", which stops the recording and sends once the text is in. An empty recording ends in `no-speech`, which drops the queued send. | `ChatComposer.tsx:2195-2197`; `useEnvironmentSpeechInput.ts:292-312` | A Send click during hands-free must cancel the idle recording and send directly (1.3). |
| A thread draft is a persistent target that **keeps recording when you switch thread** (`ownerChanged` returns early); `start()` does nothing while another draft holds the mic | `voiceInputSession.ts:53-54`, `:286-289`, `:257-260` | Switching thread must cancel the recording (T17) and tag every result with its owner. |
| Failed turns are announced as "Thread failed" with the attention kind, never `completion` | `ThreadNotificationCoordinator.tsx:146-158`, `:266-286` | Turn outcome comes from thread state, not from the completion sound. |
| The completion sound plays through the speakers | `ThreadNotificationCoordinator.tsx:159` | While hands-free is on, the spoken summary replaces the sound for the thread on screen. Otherwise the mic hears the sound. |
| On web the recorder never reports a permission problem with the "settings" action: permission is stubbed as granted, and a blocked mic reports `retry` | `voiceInputSession.ts:204`; `controller.ts:448-454` | Mic errors turn the loop off with T3's existing message (section 8). |

### 1.3 Small changes to T3 the loop needs

1. **Controller:** an optional `routeTranscript(raw, draft) → "consumed" | "message"` dependency, called before `postProcess`. A consumed utterance skips cleanup and commit and ends idle. Also `released(): Promise<void>`, which resolves once the current session's mic is released (the existing `released` promise, `controller.ts:217`), and `cancel()` returning that promise.
2. **Voice session:** pass `routeTranscript` through. Let the owner replace `onDurationLimit`. Expose `released()`.
3. **Speech-input hook:** while hands-free is listening and no speech has been heard, `freezesEditor` is false. A Send click calls the loop's `manualSend` instead of `submitAfterDictation`.
4. **Notification audio:** export `playSpeech(wav)` using the unlocked context. Skip the completion sound for the thread on screen while hands-free is on.
5. **Voice providers:** speech-to-text and text-to-speech go through a provider registry on the server, so you can switch to any API voice model at any time (section 14).

codex-voice runs the same loop in the terminal and is the reference:
- **Routing** (`on_local_voice_transcript`, `codex-rs/tui/src/chatwidget/realtime/local_voice.rs:457-490`):
  1. A held message's "send"/"cancel", only while something is held (`held_input_command`, `:83-105`).
  2. Approval answers and voice commands.
  3. While an approval is open, refuse everything else with "Say approve or deny." (`:515-526`).
  4. Otherwise hold the message, appending to anything already held (`:496-501`).
- **Echo gate:** `codex-rs/local-voice/src/engine.rs:344-356` and `:471-492` drop mic audio while speaking and for a 400 ms tail. Barge-in is off by default (`local-voice/src/config.rs:381-384`).
- **Send delay:** defaults to 5000 ms (`codex-rs/config/src/config_toml.rs:806-808`).

## 2. The loop at a glance

```
 Escape / "stop listening" / fatal mic error / consent lost (from any mode) ──▶ Off or Paused

 Off ─enable─▶ Arming ─recording─▶ Listening ─speech─▶ Hearing ─1 s quiet─▶ Finishing
                                     ▲  ▲                                     │
                                     │  │    routed: consumed or message      │
                                     │  └──── Settling (mic released) ◀───────┘
                                     │              │
                                     │              ├─ held & countdown ended & no request ─▶ Sending ─▶ Settling
                                     │              └─ something to say (prompt / summary) ─▶ Playing ─▶ Echo tail
                                     └───────────────────────────────────────────────────────────────────┘
```

`held` (a spoken message waiting to be sent) and `requests` (open approvals
and questions) are not modes. They are separate fields that change what each
mode does. The recorder runs only in Listening and Hearing. Every way back
to Listening goes through Settling, which waits until the mic is released.

## 3. State machine

The loop is a pure reducer in client-runtime:
`step(state, event, now) → { state, effects[] }`. A thin web driver turns
effects into calls and feeds events back. No timers or I/O live in the
reducer, so every row below is a table test.

### 3.1 State

```ts
type LoopMode =
  | "off" | "paused"   // recorder off; paused resumes on a click or the shortcut
  | "arming"           // first session.start() running
  | "listening"        // recording, no speech yet; editor unfrozen
  | "hearing"          // recording, you are speaking
  | "finishing"        // stop() called: transcribing / cleanup / commit
  | "settling"         // waiting for released() before the next step
  | "sending"          // recorder released, submit in flight
  | "playing"          // TTS (prompt or summary); recorder off
  | "echo-tail";       // 400 ms after playback; recorder off

type LoopState = {
  mode: LoopMode;
  ownerKey: string | null;                 // the draft the loop serves
  held: { start: number; text: string; deadline: number | null } | null;
  requests: Map<RequestId, { kind: "approval" | "question"; pendingGrant: Decision | null }>;
  speech: { since: number; quietSince: number | null } | null;
  turnRunning: boolean;
  speakQueue: { text: string; priority: "request" | "status" | "summary" }[];
  after: "listen" | "send" | "play" | "pause" | "off";  // what settling leads to
  echoUntil: number | null;
  consecutiveErrors: number;
  lastActivityAt: number;                  // last speech, send, or playback
  profile: VoiceProfile;                   // the voice models in use (section 14)
  pendingProfile: VoiceProfile | null;     // chosen, applied at the next safe point
};
```

`held.deadline` is `null` (frozen) whenever any of these hold:
- `requests` is not empty;
- mode is `hearing`, `finishing`, `playing` or `echo-tail`;
- `held` is null.

When the deadline comes back from frozen, it is reset to `now + delay`, never
resumed part-way.

### 3.2 Events

Every event that comes from the recorder carries the `ownerKey` it was
started for. Events whose owner isn't `state.ownerKey` are dropped.

| Event | Raised by |
|---|---|
| `enable(owner, requests)`, `disable`, `pause` | UI (button, shortcut, Escape); requests seeds the open list |
| `recorderPhase(owner, phase, errorCode?)` | controller `onStateChange` |
| `released(owner)` | the driver, when `released()` resolves |
| `level(v)`, `preview(text)` | `onLevel`, `onText` |
| `capReached(owner)` | the loop's own `onDurationLimit` |
| `routed(owner, "consumed", action)` | `routeTranscript` (action: answer, send, cancel, stop, refused) |
| `committed(owner, start, text)` | after `commitDraft`, with the span actually inserted (after cleanup and spacing) |
| `draftEdited` | a keyboard edit to the draft (not from voice) |
| `manualSend` | Send clicked while the loop is on |
| `requestsChanged(list)` | `usePendingThreadRequests` for the thread on screen; a full snapshot, in **any** mode |
| `turnStarted`, `turnEnded(outcome, answer?)` | thread state for the thread on screen: outcome is completed, failed or stopped |
| `spoken`, `speakFailed` | TTS playback ended / could not play |
| `tick` | the driver, every 250 ms while a deadline or echo tail is set |
| `ownerChanged(owner, requests)` | composer shows another draft |

### 3.3 Effects

`startSession` (first start), `startRecording`, `stopRecording`,
`cancelRecording`, `awaitReleased`, `submitDraft`,
`removeDraftSpan(start, text)`, `respondApproval(id, decision)`,
`selectOption(questionId, value)`, `advanceQuestion`, `speak(text)`,
`stopSpeaking`, `toast(message)`, `setEditorFrozen(bool)`.

### 3.4 Transitions

"Settle to X" means: set `after = X`, go to `settling`, emit
`awaitReleased`. On `released`, act on `after` (rows S1–S5).

| # | From | Event / condition | To | Effects |
|---|---|---|---|---|
| T1 | off, paused | `enable(owner, requests)` with audio consent | arming | seed `requests`; `startSession`; unlock audio |
| T2 | arming | `recorderPhase(recording)` | listening | `setEditorFrozen(false)` |
| T3 | arming | `recorderPhase(error)` | off | `toast(reason)` |
| T4 | listening | endpointer: speech started (section 4) | hearing | freeze `held`; `setEditorFrozen(true)` |
| T5 | hearing | endpointer: speech ended | finishing | `stopRecording` |
| T6 | hearing | speech too short and no preview text | listening | `setEditorFrozen(false)`; reset `held.deadline` if it can run |
| T7 | finishing | `routed(consumed, action)` | settling | do the action (section 5); after = `pause` for "stop listening", `send` for an allowed "send", else `listen` |
| T8 | finishing | `committed(start, text)` | settling | if `held` and `start` is right after it, extend `held.text`; else `held = {start, text}`; after = `send` if delay is 0 and no request, else `listen` |
| T9 | finishing | `recorderPhase(error, no-speech)` | settling | after = `listen` |
| T10 | listening | `tick`, `held` set, deadline passed, no request | settling | `cancelRecording`; after = `send` |
| T11 | listening | `manualSend` | settling | `cancelRecording`; after = `send` (sends the draft as it is, even with a request open: a click is your decision) |
| T12 | any | `draftEdited` | same mode | clear `held` (the text stays). If mode is listening: `cancelRecording`, settle to `pause`, `toast("Typing: hands-free paused")` |
| T13 | any | `requestsChanged(list)` | same mode | replace `requests` (keep `pendingGrant` only for ids still open); queue a spoken prompt for each new id (priority `request`); refreeze or reset `held` |
| T14 | any but off/paused | `turnEnded(outcome, answer)` | same mode | `turnRunning = false`; queue summary, or "The turn failed. Details are on screen." |
| T15 | listening | `speakQueue` not empty | settling | `cancelRecording`; after = `play` |
| T16 | playing | `spoken` or `speakFailed` | echo-tail (spoken) or settling to listen (failed) | `echoUntil = now + 400 ms`; on failure, toast once per session |
| T17 | echo-tail | `tick`, now ≥ `echoUntil` | listening via `startRecording`, or playing if more is queued | reset `held.deadline` if it can run |
| T18 | any but off | `disable` / fatal error / consent lost | off | `cancelRecording`, `stopSpeaking`; `held` and the draft text stay |
| T19 | off, paused | `ownerChanged(owner, requests)` | same mode | update `ownerKey`, `requests`; clear `held` |
| T20 | any active mode | `ownerChanged(owner, requests)` | settling | `cancelRecording` (not `session.ownerChanged`), `stopSpeaking`; clear `held`; update owner and requests; after = `listen` (starts a new session for the new owner) |
| T21 | listening | `capReached` | settling | `cancelRecording` (silence is never transcribed); after = `pause` if no turn is running and nothing happened for 5 min, else `listen` |
| T22 | hearing | `capReached` | finishing | `stopRecording` (a very long utterance is transcribed as usual) |
| T23 | listening, hearing, finishing | `recorderPhase(error, code)` | settling, or off | fatal codes (`microphone-blocked`, `microphone-disconnected`, `microphone-failed`, `unavailable`, `language-unsupported`) → off with T3's message. Others: `consecutiveErrors += 1`; `cancelRecording` (also clears the stored retry); after = `listen`, or `off` with a toast at 2 |
| T24 | any | `turnStarted` | same mode | `turnRunning = true` |
| S1 | settling | `released`, after = `listen` | listening | `startRecording` (or `startSession` for a new owner) |
| S2 | settling | `released`, after = `send`, `held` intact or manual, **no request** (or manual) | sending | `submitDraft`; clear `held` |
| S3 | settling | `released`, after = `send`, but a request opened, the draft was edited or the owner changed meanwhile | listening | `startRecording`; nothing sent |
| S4 | settling | `released`, after = `play` | playing | `speak(next in queue)` |
| S5 | settling | `released`, after = `pause` / `off` | paused / off | none |
| S6 | sending | submit done | listening | `startRecording`; `lastActivityAt = now` |

Successful utterances (T7, T8) reset `consecutiveErrors` to 0. Events that
arrive in a mode with no row are ignored, and the property test
"no event is lost that changes safety" (section 7) checks that ignoring them
is safe.

## 4. End of utterance (endpointer)

A pure function over the level stream. Durations are in milliseconds, so the
web's ≈ 50 ms readings and the phone's 80 ms readings behave the same.

- **Noise floor:** the 20th percentile of the level over the last 3 s while
  not speaking. It is seeded from the first 500 ms after arming, but readings
  above 0.1 are left out of the seed. If the level stays flat (within ±20 %)
  for 4 s during "speech" with no new preview text, that level is taken as
  the new floor. A fan switching on then can't keep the recording open.
- **Speech starts:** level > min(0.6, max(floor × 3, 0.04)) for 100 ms. The
  cap of 0.6 keeps the threshold reachable in a loud room, since the level
  never exceeds 1. `speech.since` is set to the first reading above the
  threshold.
- **Speech ends:** after speech, level < min(0.4, max(floor × 2, 0.03)) for
  700 ms. Any new preview text resets the quiet timer.
  - The worklet's 200 ms fall smoothing takes about 0.5–0.7 s to bring a
    speech level under the threshold. That happens before the quiet timer
    starts, so the pause you actually make is about 1.2–1.4 s.
  - Measure this in phase 2 and tune the 700 ms to taste.
- **Too short:** under 250 ms of speech with no preview text is ignored (T6).
  When a request is open or a message is held, the minimum drops to 100 ms.
  "No", "yes", "send" and "done" are short and arrive before any preview
  text.
- **Longest utterance:** 60 s, after which speech is ended anyway.
- **Upgrade path:** server-side end of speech with Silero, as a stream event.
  The reducer doesn't change.

## 5. Routing each utterance

`routeTranscript` runs on the raw transcript before cleanup (`postProcess`,
`controller.ts:634`). Cleanup could reword "option 2" or "confirm", and
commands shouldn't wait for it. Its result arrives as `routed(...)`. A message
continues through cleanup and commit and arrives as `committed(...)`, with the
span actually inserted.

Order, first match wins. This differs from codex-voice, which checks "send"
and "cancel" first: here request answers come first, because a request
changes what "cancel" means.

1. **A request is open** (`requests` not empty). The answer applies to the
   first open request, the one T3 shows.
   - **Approval:**
     - "No", "decline", "deny": `respondApproval(decline)` at once.
     - "Stop", "cancel": `respondApproval(cancel)` at once.
     - "Approve", "yes", "always allow": set `pendingGrant`, queue "…? Say confirm."
     - "Confirm" with a `pendingGrant`: respond with that grant.
   - **Question:**
     - "Option 2", "the second one" or an option label selects it.
     - For `multiSelect`, each utterance toggles options.
     - "Done" or "next" advances.
   - **Anything else:** clear the `pendingGrant` and refuse, like codex-voice:
     queue "Not sent: say approve or decline" (or "Say an option number").
     Nothing reaches the draft while a request is open.

   All of these are consumed.
2. **Loop commands**, whole utterance only:
   - **While `held` is set** (ported from `held_input_command`):
     - Its send phrases ("send", "send it", "submit", "go", …) send.
     - Its cancel phrases ("cancel", "never mind", "scratch that", "don't send", "discard", …) `removeDraftSpan(held)`.
   - **Any time:** "stop listening" or "pause listening" pauses. This one is
     new, not in codex-voice.

   All of these are consumed.
3. **Message:** continue to cleanup and commit (T8).

Negations and hedges ("don't approve", "maybe yes") never answer a request.
An answer that fits two options matches neither (phase 1 rules).

## 6. Timing defaults

| Setting | Default | Source |
|---|---|---|
| Send delay (`voiceSendDelaySeconds`) | 5 s; 0 sends as soon as the text is in (still never while a request is open) | `config_toml.rs:806-808` |
| Speech start | above threshold for 100 ms | new |
| Quiet before end of speech | 700 ms after the level drops (≈ 1.2–1.4 s of real pause) | plan, phase 2, corrected for the worklet's smoothing |
| Shortest speech | 250 ms; 100 ms while a request is open or a message is held | new |
| Longest utterance | 60 s | new |
| Countdown display | 1 s steps from a stored deadline, so throttled timers can't stretch it | codex-voice `SEND_TICK`, `local_voice.rs:55` |
| Echo tail after playback | 400 ms | codex-voice `echo_tail_ms` |
| Idle pause | at the 5-minute cap, if no turn ran and nothing was spoken, sent or played in that time | T21 |
| Grant confirm window | until the next utterance or the request closes; no timer | phase 1 plan |

## 7. Invariants

Each one is a property test: random event sequences through the reducer,
checking the property after every step.

- **I1. No automatic send while a request is open.** `submitDraft` is emitted
  only by S2. S2 checks `requests` at release time, not when the countdown
  ended. Only a Send click (T11) sends with a request open.
- **I2. Nothing grants without "confirm".** Grant decisions (`accept`,
  `acceptForSession`, `acceptAlways`) go through `pendingGrant`. A
  `pendingGrant` is dropped by any other utterance or when its request
  closes. Refusals and cancel apply at once.
- **I3. One recording at a time, started only after release.**
  `startRecording` and `startSession` are emitted only from S1, S6 or T17,
  each after `released` or with the recorder known idle.
- **I4. Half duplex.** No recorder effect while mode is `playing` or
  `echo-tail`, and `speak` only in `playing`. Every spoken text goes through
  T15, prompts and "Say confirm." included. Our own voice can't confirm a
  grant.
- **I5. Typing wins.** A keyboard edit clears `held` in every mode (T12), and
  in listening it pauses the loop. Voice never sends text you have touched.
  "Send" does nothing when nothing is held.
- **I6. One owner.** Recorder events from another owner are dropped. Switching
  thread cancels the recording and stops playback (T20), and sends nothing.
- **I7. Your speech beats TTS.** Playback starts only from listening with no
  speech (T15). The queue plays request prompts first, then status, then
  summaries.
- **I8. Consent unchanged.** T1 needs the same audio grant as dictation, and
  losing it is T18. Switching thread while off or paused never turns the mic
  on (T19).
- **I9. No hidden recording.** The voice pill shows the mode whenever it isn't
  off. Paused, playing and echo-tail never record.
- **I10–I13** cover switching voice providers (section 14.5).

## 8. Failure handling

| Failure | Loop response |
|---|---|
| No speech in an utterance | Re-listen silently (T9) |
| `draft-changed` (owner gone or changed while finishing) | Dropped by the owner check; T20 has already moved on |
| Transient transcription or stream error | Cancel (clears the stored retry), re-listen; off with a toast after 2 in a row (T23) |
| Mic blocked, disconnected or failed | Off, with T3's existing message (its action is "retry" on web) |
| Kokoro unreachable | `speakFailed` → listen again; toast once per session (T16) |
| Turn failed or stopped | Spoken "The turn failed. Details are on screen." (T14) |
| Tab hidden | Keep going; deadlines are timestamps (locked decision 2) |

## 9. Later improvements

- **Pre-roll buffer:** keep the last 300 ms of audio in the worklet. Then a
  meter-only idle state can start recording on speech without clipping the
  first word, and no audio is streamed while nobody talks.
- **Barge-in:** during playback, meter-only capture. 24 dB over the floor for
  300 ms stops playback and starts recording (codex-voice defaults; off there
  too).
- **Server-side end of speech** with Silero.
- **Background threads:** speak summaries for threads that aren't on screen.

## 10. Where the code goes

| File | New or changed | Content |
|---|---|---|
| `packages/client-runtime/src/voice-loop/loop.ts` + test | new | Reducer; table tests for every row; invariant property tests |
| `packages/client-runtime/src/voice-loop/endpointer.ts` + test | new | Section 4, tested on recorded level sequences |
| `packages/client-runtime/src/voice-loop/commands.ts` + test | new | Held send/cancel lists, stop listening |
| `packages/client-runtime/src/state/voiceRequests.ts` + test | new (phase 1) | Request matcher |
| `packages/client-runtime/src/voice-loop/summary.ts` + test | new (phase 3) | Spoken summary |
| `packages/client-runtime/src/voice-input/controller.ts` | small | `routeTranscript`, `released()`, `cancel()` returns a promise |
| `apps/web/src/speech/voiceInputSession.ts` | small | Pass `routeTranscript`; replaceable `onDurationLimit`; `released()` |
| `apps/web/src/speech/useEnvironmentSpeechInput.ts` | small | `freezesEditor` false while hands-free listens; Send goes to `manualSend` |
| `apps/web/src/speech/useHandsFreeLoop.ts` | new | Driver: timers, owner tags, session calls, request snapshots, turn events, playback |
| `apps/web/src/threadNotifications.ts` | small | `playSpeech(wav)` on the unlocked context |
| `apps/web/src/components/ThreadNotificationCoordinator.tsx` | small | Skip the completion sound for the on-screen thread while hands-free is on |
| `apps/web/src/components/chat/ChatComposer.tsx` | small | Mount the driver; keyboard edits → `draftEdited` |
| `VoiceInputPill.tsx` / `ComposerSpeechButton.tsx` | small | Mode, countdown, paused |

## 11. Test scenarios

Each runs on the reducer with a fake clock. The driver runs them again in a
browser test, with the real `VoiceInputController` (`retryFailedRecording:
true`) and a persistent thread target.

**Basic loop**
1. Say a message, stay quiet: one send, after release, then listening.
2. "Send" within 5 s sends at once. "Send" with nothing held does nothing.
3. "Never mind" after a two-part message removes both parts (the span was extended).
4. Keep talking at 3 s: the countdown freezes; the second part joins; a fresh 5 s starts.
5. A cough while held: T6 resets the countdown; it doesn't stay frozen.
6. Delay 0: sends right after commit, but not with a request open.

**Typing and sending by hand**
7. Type while listening: the editor isn't frozen; the loop pauses; nothing is sent.
8. Type while hearing or playing: `held` is cleared, and returning to listening never sends it.
9. Click Send while listening: the idle recording is cancelled, the draft is sent once.

**Requests**
10. An approval opens while finishing: the commit holds frozen. Nothing is sent until the approval closes, then 5 s more.
11. Two approvals open, the first closes: still frozen.
12. A request already open at enable or thread switch: it is in `requests` from the start.
13. Countdown ends, then a request opens before release: S3 sends nothing.
14. "Yes", then "confirm" approves. "Yes", then "what does it run?" refuses and drops the grant. "No" declines at once.
15. "Say confirm." is played with the recorder off; an echo of "confirm" can't be heard.
16. Multi-select: "one and three", then "done".

**Playback**
17. Turn ends while you speak: the summary waits; it plays from listening; the recorder is off during playback and the 400 ms tail.
18. Turn ends while held: the countdown freezes during playback and restarts at 5 s after.
19. Kokoro down: `speakFailed`, back to listening, one toast.

**Owner, errors, limits**
20. Switch thread while finishing: the old transcript is dropped by the owner check; nothing reaches the new thread.
21. Switch thread while off: the mic stays off.
22. A transient error, then a good utterance: the counter resets. Two errors in a row: off.
23. A transcription failure: the restart doesn't replay the old audio.
24. Five minutes of silence: cancelled, not transcribed; paused only if no turn ran.
25. Speech ongoing at the cap: transcribed as usual.
26. A fan starts mid-utterance: the floor adapts and speech ends within 4 s.
27. A one-word "no" with a request open: heard (100 ms minimum).

## 12. Locked decisions

These were open questions until the lock. Each is settled at the recommended
option.

1. **Send click with a request open:** a click sends, and declines the
   request, as T3 already does (T11). A click is an explicit decision; voice
   never does this.
2. **Hidden tab:** the loop keeps going and keeps sending. Deadlines are
   timestamps.
3. **Idle cost:** accepted. With cloud transcription, up to 5 minutes of
   silence is streamed per listening cycle, until the pre-roll buffer
   (section 9) removes it.
4. **Typing pauses hands-free (T12).** Typing means you took over.
5. **Approvals by voice:** answered by word and option label only. T3's
   buttons get no numbers (from the voice plan).
6. **Spoken answers:** on by default, as in codex-voice (from the voice plan).
7. **Default profile:** Local (local transcription and Kokoro). It is also
   the fallback (section 14). A cloud profile is used only after you choose it
   and give consent.

## 13. Review log

Revision 2 follows a review by two Google Antigravity agents (`agy`, model
Gemini 4 Neon High, read-only): one fact-checked each citation, one reviewed
the design. I checked every finding against the source before changing
anything. All of them held. The main changes:

- **The recorder's lifecycle.** Restarts wait for the mic to be released
  (Settling mode, `released()`). Starting straight from the idle callback
  fails with `already-recording` (`controller.ts:333-366`, `:696-699`).
- **Held message and modes.** `held` is now a field, not a mode. A cough no
  longer freezes the countdown forever. Typing clears it in every mode.
  "Send"/"cancel" only act while something is held. Multi-part messages
  extend the span.
- **Requests.** They are a full snapshot, accepted in any mode, seeded on
  enable and thread switch. The send is re-checked at release time.
  Unmatched speech while a request is open is refused, as codex-voice does,
  instead of going to the draft.
- **Spoken text.** All of it goes through Playing and the echo tail,
  including prompts and "Say confirm.", so our own voice can't confirm a
  grant. The speak queue is drained. TTS failure has an exit.
- **T3 behaviours the first version missed:**
  - The editor is frozen while recording.
  - Send-after-dictation drops a send on an empty recording.
  - Thread drafts keep recording across a thread switch.
  - Failed turns aren't `completion`.
  - The audio context is private.
  - The cap transcribes silence.
  - `draft-changed` only covers owner changes.
  - Web mic errors use "retry", not "settings".
- **Endpointer.**
  - Durations are now in milliseconds.
  - Thresholds are capped so speech can still be detected in a loud room.
  - The floor adapts to a steady noise.
  - Preview text resets the quiet timer.
  - Short answers have a lower minimum.
  - The smoothing delay is now accounted for.
- **Citations corrected:**
  - `engine.rs:471-492`
  - `controller.ts:634` for `postProcess`
  - `ChatComposer.tsx:1190-1196`
  - the codex-voice routing order (send/cancel first there)
  - `requestMicrophone.ts:5` wording

## 14. Switching voice providers (revision 3)

Goal: at any moment, switch the voice models the loop uses to any API-based
model, or back to local, without restarting the loop, losing words or
breaking a rule above.

### 14.1 What exists today

- **T3 transcription:** local models (streaming) plus three fixed cloud providers: `openai`, `xai`, and `openrouter` with any OpenRouter transcription model (`packages/contracts/src/speech.ts:11`).
  - Cloud transcription sends the whole recording as one WAV upload (`apps/server/src/speech/CloudSpeech.ts:30-34`).
  - Keys live in server settings (`cloudSpeechCredentials`, `packages/contracts/src/settings.ts:1401`, written by `CloudSpeech.setKey`, `CloudSpeech.ts:171-181`). They can be secret references, and the browser never sees them.
- **Consent:** each audio grant names its destination: an environment, or a cloud provider (plus the model for OpenRouter) (`packages/contracts/src/settings.ts:389-403`). Changing destination needs a new grant.
- **One session per destination:** the web keeps a recording session per destination, and a destination change abandons the running recording and pending work (`apps/web/src/speech/voiceInputSession.ts:355-366`, `useEnvironmentSpeechInput.ts:218`). Switching therefore has to wait for a point where nothing is being recorded.
- **T3 text-to-speech:** none.
- **codex-voice:** speech-to-text and text-to-speech are already pluggable: an OpenAI-compatible HTTP service (base URL, path, model, key from an environment variable) or a local command (`codex-rs/local-voice/src/stt.rs:40-41`, `tts.rs:51-53`).

### 14.2 Provider model

A **provider** is one configured API. A **voice profile** is the pair the loop
uses at a time. Switching means picking another profile.

```ts
type VoiceProviderConfig = {
  id: string;                          // "openai", "groq-whisper", "elevenlabs", "kokoro-local", ...
  label: string;
  adapter: "openai-compatible" | "elevenlabs" | "google" | "deepgram" | "realtime-openai" | "realtime-gemini" | "local";
  baseUrl?: string;                    // for openai-compatible
  model?: string;
  key?: SecretReference;               // server-side, like cloudSpeechCredentials
  roles: ("stt" | "tts")[];
};

type ProviderCapabilities = {
  stt?: { mode: "batch" | "streaming"; endpointing: "client" | "server"; languages: string[] | "any" };
  tts?: { mode: "batch" | "streaming"; voices: string[]; formats: ("wav" | "pcm16" | "mp3")[] };
  location: "local" | "environment" | "cloud";
};

type VoiceProfile = {
  id: string;                          // "Local", "OpenAI", "ElevenLabs", ...
  stt: { providerId: string; model?: string; language?: string };
  tts: { providerId: string; model?: string; voice?: string } | null;  // null = don't speak
};
```

**Adapters on the T3 server**, in `apps/server/src/speech/providers/`:

| Adapter | Covers | Speech-to-text | Text-to-speech |
|---|---|---|---|
| `openai-compatible` | OpenAI, Groq, Together, Fireworks, Mistral, local Whisper and Kokoro servers, and any service with `/v1/audio/transcriptions` and `/v1/audio/speech` | batch upload, the same request shape as codex-voice's `OpenAiStt` | `POST /audio/speech` |
| `elevenlabs`, `google`, `deepgram`, … | Services with their own APIs | per service | per service |
| `realtime-*` | Live voice services (OpenAI realtime, Gemini Live and similar), used **only** for input transcription, server-side end of speech, and speaking our text | streaming, server endpointing | streaming |
| `local` | T3's existing local models, and Kokoro on this machine | streaming (existing) | Kokoro through `openai-compatible` |

T3's existing `openai`, `xai` and `openrouter` providers become built-in
entries in this registry. They keep their consent rules and saved keys, so
nothing changes for current users.

New routes:
- `GET /api/voice/providers`: providers, capabilities, whether each has a key, and the profiles.
- `POST /api/voice/speak {text, profileId}`: replaces the plan's single-URL route.

Speech-to-text keeps T3's existing transcription path, with the destination
extended (14.4).

### 14.3 How a switch works

You switch from the voice pill (a profile menu), the command palette, a
keyboard shortcut that cycles profiles, or settings. Spoken switching ("use
OpenAI voice") is allowed only to a profile whose providers already have a
grant (14.4). A switch is the event `profileChanged(profile)`, accepted in
every mode. It never cuts an utterance or a clip in half.

| # | From | Event / condition | To | Effects |
|---|---|---|---|---|
| P1 | off, paused | `profileChanged` | same | `profile = new`; nothing starts |
| P2 | listening | `profileChanged`, grants present | settling | `cancelRecording` (nothing heard yet, so nothing is lost); `pendingProfile = new`; after = `listen` |
| P3 | hearing, finishing | `profileChanged` | same | `pendingProfile = new`. The current utterance finishes on the old provider. |
| P4 | playing, echo-tail | `profileChanged` | same | `pendingProfile = new`. The current clip finishes in the old voice; queued text is spoken in the new one. |
| P5 | settling | `released`, `pendingProfile` set | as S1–S5 | `profile = pendingProfile`; S1 starts a **new session for the new destination** |
| P6 | any active | `profileChanged`, a provider lacks a grant or a key | paused | `toast("Allow audio to <provider>")`, then T3's existing consent dialog; `pendingProfile` waits; resumes after the grant |
| P7 | any active | provider error (`missing-key`, `unavailable`, rate limit) | as T23 | counts as a transient error. **No silent switch to another cloud provider.** It falls back only to a profile you marked as fallback, and only if that profile already has its grants (normally Local). |

Other effects of a switch:
- **Held message and open requests stay as they are.** They are text in T3, independent of the provider.
- **Endpointing follows the provider.** If the new speech-to-text provider ends speech on its side (`endpointing: "server"`), the level endpointer (section 4) is replaced by the provider's speech-start and speech-end events. The reducer receives the same events either way.
- **Language:** a profile can set a language. If the provider doesn't support the T3 language setting, the pill warns before the switch.

### 14.4 Consent, keys and remote clients

- **Audio:** T3's audio grant destination gains a third cloud form,
  `{ kind: "cloud", environmentId, provider: "custom", providerId, model? }`.
  The grant names the exact provider and model, as OpenRouter grants already
  do. A profile is usable only when its speech-to-text destination is granted.
- **Text sent for speech:** spoken summaries and prompts contain your agent's
  answers. Sending them to a cloud text-to-speech provider gets its own grant
  per provider, modelled on the cleanup grant (`voiceConsent.ts:113-116`).
  Local Kokoro needs none.
- **Keys** stay on the T3 server, stored like `cloudSpeechCredentials`. A
  phone or remote browser uses the keys of the environment it talks to and
  never holds them. A provider without a key is listed but can't be chosen.
- **Live voice services** run without generating replies of their own,
  wherever the API allows it. Anything they generate besides the transcript
  of your speech and the audio of our text is discarded. Approvals are
  answered only from the transcript of your own words, never by the voice
  model. codex-voice's local mode follows the same rule.

### 14.5 Invariants for switching

- **I10. Only granted destinations.** Audio goes only to the speech-to-text
  destination in the current grant. Answer text goes only to a text-to-speech
  provider you allowed. A failure never moves either to another cloud
  provider (P7).
- **I11. One utterance, one provider.** Each utterance is recorded and
  transcribed by exactly one provider, and switching loses no speech. P2 acts
  only when nothing has been heard; P3 waits for the utterance to finish.
- **I12. Same safety on every provider.** I1–I9 don't depend on the provider.
  Request answers come only from the transcript of your speech, and a voice
  model's own output never reaches routing.
- **I13. You can see what is in use.** The pill always shows the active
  profile, and the pending one while a switch waits.

### 14.6 Tests

28. Switch while listening: the recording is cancelled and the next utterance goes to the new destination.
29. Switch while hearing: the utterance is transcribed by the old provider, and the next one by the new.
30. Switch while a summary plays: that clip finishes; the next clip uses the new voice.
31. Switch to a provider with no grant: paused, consent asked; nothing is sent before the grant.
32. The cloud provider fails: two errors, then fallback to Local only if Local is marked as fallback; never to another cloud provider.
33. Switch to a provider with server-side endpointing: level-based speech events stop, the provider's events drive the loop, and every safety property test still passes.
34. A held message with a 3 s countdown when you switch: the countdown restarts after the switch settles; nothing is sent twice.
35. Remote client: the provider list shows key status from the server; no key reaches the browser.

### 14.7 Files

| File | New or changed | Content |
|---|---|---|
| `packages/contracts/src/speech.ts` | changed | `VoiceProviderConfig`, `ProviderCapabilities`, `VoiceProfile`, the `custom` destination |
| `apps/server/src/speech/providers/registry.ts` + adapters + tests | new | Registry; `openai-compatible` adapter first, tested against a fake HTTP server; native adapters one by one |
| `apps/server/src/speech/CloudSpeech.ts` | changed | Becomes the built-in `openai`/`xai`/`openrouter` entries of the registry |
| `apps/server/src/speech/TextToSpeech.ts` + `http.ts` | new / changed | `/api/voice/speak` through the registry; `/api/voice/providers` |
| `apps/web/src/components/settings/VoiceSettingsPanel.tsx` | changed | Providers (base URL, model, key), profiles, fallback |
| `apps/web/src/speech/voiceConsent.ts` | changed | `custom` destination; text-to-speech grant |
| Voice pill / command palette | changed | Profile menu, cycle shortcut, pending-switch indicator |
| `packages/client-runtime/src/voice-loop/loop.ts` | changed | P1–P7, `profile`/`pendingProfile`, endpointing source |

## 15. Lock and change control

**Locked** (changing any of these needs a new revision):
- **The layers and their boundaries:**
  - a pure reducer in client-runtime, with no timers or I/O;
  - a web driver that does all the effects;
  - small hooks in T3's recorder, session, composer and notification audio;
  - server voice routes behind a provider registry;
  - providers reached only through that registry.
- **The modes, events, effects and transition rows** in sections 3 and 14.3.
- **Invariants I1–I13.** They may become stricter without a revision.
  Loosening one needs your explicit sign-off.
- **The routing order** in section 5, and the refusal of unmatched speech
  while a request is open.
- **The provider and profile model:**
  - the consent rules: one grant per audio destination, a separate grant for
    sending answer text, no silent fallback to another cloud provider;
  - keys kept only on the server.
- **The locked decisions** in section 12.

**Not locked** (tune freely, recording the change in the doc):
- the numbers in sections 4 and 6, which phase 2 measures;
- word lists and spoken or on-screen wording;
- file names and the split of code inside a module;
- which native provider adapters to add, and in what order.

**How a locked part changes:**
1. Write the reason and the change as a new revision in section 13.
2. Update the transition table, the invariants and the diagram together.
3. Change the reducer tests first, then the code.

If building it shows that something locked can't work as written (for
example, T3 changed upstream), stop and raise it. Don't work around it in
code.

**Baseline:**
- T3 Code `e668e614` and codex-voice `0f56b73`. Before each phase starts,
  check that the T3 lines cited for that phase still say what this document
  claims.
- **Known gap at lock:** section 14 (switching providers) has not had an agy
  review like sections 1–13. Review it before phase 3b starts.

