# Demo video guide (VD-nn)

For a narrated walkthrough that shows a feature working: a screen recording with a voice. Load it
before recording. Recording is also a debug step: it is the first time the feature is used like a
person uses it. Hand back only a video that shows it working with no issues. Tool names are examples; use what the machine has. Sources are at the end.

## Shape
- VD-00 When the video proves a feature, it is the end-to-end acceptance test. Agree the requirements
  with the user before building; write the demo script from them, one scene per requirement, before
  the code; then drive the real app the way the user would and record it, as if demoing to them.
  Every agreed requirement is shown working in the video; anything not shown is not accepted.
- VD-01 Organise by what the viewer wants to do ("Start a chat", "Find an old conversation"), not by
  screen or menu.
- VD-02 Each part: one sentence for the goal, do it live, then say what changed on screen and why it
  matters. One thing at a time; let each action finish before talking about the next.
- VD-03 Open with the first launch (or the state the viewer starts from). End with a recap of the three
  or four things to try first.
- VD-04 Never hide or edit out a problem. When recording shows a bug, a wrong label, a confusing step or
  a slow response, stop, fix the cause in the code, and record again. Repeat until a take shows no
  issues. A take with a problem in it is a bug report, not a deliverable.

## Narration
- VD-10 Say "you". Plain spoken English, short sentences, one idea each, contractions are fine, like
  a colleague at their desk.
- VD-11 Say what to do, then why: "Click New chat. Each chat keeps its own history."
- VD-12 Name controls exactly as labelled on screen. No internal ids, paths, enum names or words that
  are not visible ("the Memory section" when the screen says "Memory").
- VD-13 A shortcut once per control, after the click: "Click Settings, or press F4."
- VD-14 No marketing words (seamless, powerful, effortlessly, unlock). No filler openers ("Now let's go
  ahead and", "As you can see"). Do not read out every field; skip the obvious.
- VD-15 Write the script, read it aloud in your head, rewrite anything that sounds like
  documentation, then cut a third of the words. Narrate only what is visible at that moment.

## Capture
- VD-20 Record the screen continuously while you operate the app: the viewer sees the pointer move,
  clicks land, menus open and text being typed. Lay the voice over the live footage. Stills are for
  title cards only. Examples: ffmpeg x11grab (Linux), gdigrab (Windows), avfoundation (macOS); a
  virtual display such as Xvfb when there is no screen.
- VD-21 Mouse first: click buttons, tabs and menus, open right-click menus. Use keys for the shortcut
  you are teaching or for typing text. Drive it with xdotool, AutoHotkey or cliclick.
- VD-22 Glide the pointer in many small steps at a human speed (about half a second to cross the
  screen; a jump from place to place is wrong), and pause briefly before each click. Make the pointer visible; if the app draws it badly, say so in the
  log, do not fake it.
- VD-27 Do not change the app to make recording easier (no debug hooks, no test-only builds).
  Find controls the way a person does: by what is on screen, or through the platform's
  accessibility tree.
- VD-23 Size the app window to fill the frame (1280x720 or 1920x1080, 15 to 30 fps). Text must be
  readable at a quarter of the size. Raise the font size rather than zooming the video.
- VD-24 Wait for each result (poll the screen or the app, do not guess with fixed sleeps) and hold
  the final state about two seconds before moving on.
- VD-25 Nothing private on screen: no keys, tokens, emails, real names, home paths with a user name,
  other projects, notifications. Use a throwaway project and account.
- VD-26 Keep real model or service calls small and cheap; say once that the answers are real.

## Pacing and length
- VD-30 One feature: 1 to 3 minutes. A full tour: at most 10 minutes, split into chapters of about 1
  minute. Shorter is better.
- VD-31 About 140 words per minute for speech. A pause of 0.5 to 1 second after each action and
  between lines. A wait longer than 4 seconds is picture only, with a short line first.
- VD-32 A chapter title card (2 to 3 seconds, big text, title only) before each chapter. Title
  cards are made from still images and may have a short voice line.

## Audio
- VD-40 Use a local text to speech voice, one voice for the whole video (example: Kokoro, voice
  af_heart, speed 1.0). Never a cloud voice that needs a key or sends the text away.
- VD-41 Pace the actions to the voice, not the other way round: make one audio clip per sentence
  first, then drive the app so each action starts as its sentence is spoken, and wait for the clip
  to end before the next action. Record every action's time in an offsets file. One audio block per
  chapter with the actions run as fast as the script allows is wrong: the screen races ahead.
  Do not stretch the video to the voice.
- VD-42 Even loudness, no clipping, no music under the voice.

## Files that go with the video
- VD-50 `narration.md`: every spoken line with its start time `[mm:ss]`, chapter headings, the voice
  used, and a short note on what is real.
- VD-51 Captions: an `.srt` or `.vtt` made from the same lines and times. A text transcript is
  kept beside the video, so no one has to watch it to find a step.
- VD-52 List the chapters with start times (in `narration.md`, and in the video as chapter marks if
  the player supports them).
- VD-53 Keep `issues.md` next to the video: each problem recording found, its fix, and the take that
  shows it fixed. An issue you cannot fix stops the hand-back: report it instead of sending a video.

## Check before you hand it back
Run each, fix, run again.
1. `ffprobe`: one video and one audio stream, the duration is within the VD-30 target, and the audio
   length is within a second or two of the video.
2. Extract a frame at the start of every chapter and a few in between (`ffmpeg -ss T -i v.mp4 -frames:v 1`).
   Open and look at them: none blank or black, the app fills the frame, the text is readable.
3. Sync: for each narrated sentence, look at the frames at its start and its end. At the start the
   control it names is on screen and not yet used; by the end the action and its result are visible.
   If the result appears before its sentence, or the sentence ends before the result, re-time.
   Keep a 1 to 2 second hold on each result before the next sentence, and put waits (loading, a
   model answering) where the narration says what is happening, never in the middle of a sentence.
4. Every frame sampled is free of private data (VD-25).
5. `narration.md` and the captions match the audio; times are in order.
6. Silence longer than 4 seconds, or a clip cut off mid-word, is fixed.

## Sources
- W3C WAI, Making Audio and Video Media Accessible (captions, transcripts, descriptive transcripts):
  https://www.w3.org/WAI/media/av/
- NN/g, Video Usability (give control, say what is coming, text alternative, make every second
  count): https://www.nngroup.com/articles/video-usability/
- Our house rules for narration wording come from the owner's GUI house style (plain words).
- Our own runs: a live capture with Kokoro voice (continuous capture felt right) against a slideshow
  of stills (felt flat; no typing, pointer or menus visible).
