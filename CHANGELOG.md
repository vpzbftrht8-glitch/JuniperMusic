# Changelog

All notable changes to Juniper Music are listed here. The format follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/). A release is a `v*` tag matching `version` in
`Cargo.toml`; `.github/workflows/release.yml` builds it.

## [Unreleased]

## [0.3.3] - 2027-01-02

### Added
- A star on the song under the pointer, to add it to your Apple Music favorites.

### Changed
- The app counts a song in its own statistics once you have heard it through.
- The statistics page says why Last.fm did not answer.

### Fixed
- Reading the Last.fm history is more reliable.

## [0.3.2] - 2027-01-02

### Added
- A check of the queue for unavailable songs, with replacements to choose from.
- A statistics page, with your Last.fm history and a comparison with the people you follow.
- Smart lists: not heard in a while, recently added and often skipped.
- Daily Mixes on the home page, made from what you listen to.

### Changed
- The search shows matches from your library before Apple Music answers.
- When the queue ends, songs are picked from the whole list you were playing, not only its last song.
- Adding a song to the queue no longer opens it.
- AutoMix finds beats and song parts better, changes the bass more cleanly and no longer dips in volume.
- Crossfade and AutoMix use less memory. Seeking back more than a minute may load the song again.

## [0.3.1] - 2027-01-01

### Added
- A song that Apple Music has released again under a new ID is found by itself.

### Changed
- The settings are back to their previous look.

### Fixed
- The queue no longer marks the playing song inside an album added behind it.
- More public covers are found for uploaded files in the Discord status.
- A slimmer scrollbar in the saved TTML list.

## [0.3.0] - 2026-12-31

### Added

- Crossfade: songs now overlap.
- AutoMix (beta, off by default): DJ-style transitions.
- Pinned playlists with folders, and pinned artists.
- Options to start with Windows and to keep running in the tray on close.
- A list of pending scrobbles in the Last.fm tab.

### Changed

- New settings design.
- After playing a song from search, the queue fills with similar songs.
- Saved TTML files can be played straight from their list.

### Fixed

- The Last.fm tab was still in Russian with English selected.
- Some songs failing with "the core couldn't play the track".
- Crashes while resizing the window.
- In a duet, the pause dots appear on the side of the voice that sings next.

## [0.2.10] - 2026-12-29

### Changed

- The song card in the top bar shows the song's time all the time; release details still appear on hover.

### Fixed

- Covers of uploaded songs in the Discord status are found more often and shown properly.

## [0.2.9] - 2026-12-29

### Added

- A list of blocked artists in the settings, with a button to unblock them.
- Discord status shows a cover for uploaded songs too, when the album is found publicly.
- A click on the song's length under the progress bar shows the time left.

### Changed

- Home loads sooner; new releases appear a moment later.
- Search is faster and picks the top result, artists and albums better.
- A click on a lyric line starts just before it.
- Blocking artists is more exact.
- The window of saved TTML files shows song titles, also for files saved earlier.
- Saving your own TTML lyrics is safer, and incomplete files are refused.

### Fixed

- Generated playlist covers keep their colours in every theme.
- Autoplay no longer waits long when Apple Music is slow to answer with recommendations.
- Songs in a filtered list can no longer be reordered by accident.
- The full screen lyrics no longer show a rectangle behind the next song.

## [0.2.8] - 2026-12-28

### Added
- A search within playlists and the library's songs.
- New releases from the artists of your library on the Home page.
- Artists can be blocked from their page; their songs are then left out of what is up next.
- A window with the saved TTML files, to remove one or all of them.
- Songs, albums and playlists can be shared by copying their Apple Music link.

### Changed
- Search puts the songs you play or keep in your library first.
- Better picks of songs once the queue ends.

### Fixed
- Picking a single song from an album or playlist now puts the rest of it up next; your own queue stays.
- Repeat All goes round the whole album or playlist that was started.

## [0.2.7] - 2026-12-28

Steadier playback and a lighter large library.

### Added
- What you listen to is sent to Apple Music, for Replay, Recently Played and recommendations. It can be turned off in the general settings.

### Changed
- Your own queue is a block of its own at the top of the queue instead of a separate tab, and the «Up Next» tab is now «Queue».
- Sorting and showing a long list of songs no longer makes a second copy of every song.
- Style rules no longer in use are freed, so memory does not keep growing from them.

### Fixed
- Pause, seek and stop pressed quickly one after another are carried out in order, and a seek can no longer restart a stopped song.
- A song resumed before its audio has arrived shows as loading instead of playing.
- A core that sends too much or a broken reply, or is sent too many requests at once, can no longer grow memory without limit.
- Two copies of a song next to each other in the queue each keep their place for Previous and Repeat all.
- Importing the same queue file twice no longer doubles the history.
- A failed save of the settings and queue is tried again when the app closes.
- A file or password window left open no longer keeps the app running after it is closed.
- Lyrics with an extreme number of timestamps are refused instead of using up memory.
- More kinds of keys and passwords are hidden in the log.
- The headings of an artist's section pages are translated.

## [0.2.6] - 2026-12-27

### Added
- Home asks for the same shelves as the Home page at music.apple.com, with its mixes and stations made for you.
- Your own queue, on its own tab of the queue: «Add to queue» puts a song at its end, «Play next» at its start. It plays before the rest of what is up next and stays when you play another album or playlist.
- Q on a song's right-click menu adds it to your queue.
- The favourite star and the volume beside the title over the full-screen lyrics.
- Your own TTML lyrics can be added from the full-screen lyrics too.
- The album's animated cover on the full-screen lyrics.
- A cover shown large plays its animation at full size (H.264, usually 1080p).

### Changed
- Playing an album or a playlist no longer asks about replacing the queue, as your own queue is kept. The setting now covers clearing a queue.
- Background vocals are shown without their brackets.
- The Discord status stays up while the next song loads instead of blinking off.

### Fixed
- A background vocal that starts before its lead line is animated when it is sung.

## [0.2.5] - 2026-12-27

### Added
- Your own TTML lyrics: kept for a song, or used for one playback.
- A click on an album or playlist cover shows it large.
- Covers of songs you uploaded to your cloud library.

### Changed
- Ctrl+R draws the window from scratch without closing Juniper; it restarts only a window that
  has stopped answering.
- Behind other windows the picture is redrawn a few times a second and animated covers rest.
- Tab does nothing, and Space pauses even after a button or slider was clicked.
- Seeking in an uploaded song no longer downloads it again.

### Fixed
- Albums and playlists opened from their pages had no animated cover.
- A picture that froze while the GPU was busy is rebuilt.

## [0.2.4] - 2026-12-26

### Fixed
- Uploaded MP3 songs were stopped with «a different codec».
- Juniper comes back to the same place in the song after Ctrl+R or a restart.

## [0.2.3] - 2026-12-26

### Changed
- Ctrl+R restarts Juniper, and it restarts itself after its window has not answered for 30
  seconds (once at least 1 GB of memory is free).
- Songs you uploaded to your cloud library (MP3 or AAC) can be played.
- Last.fm takes the first artist from Apple Music, so names with a comma stay whole.
- The log records why Native Core could not play a song.
- A playing song is downloaded further ahead, to ride out a slow connection.

## [0.2.2] - 2026-12-26

### Changed
- Last.fm sends only the first artist, drops « - EP» and « - Single» from album names,
  withdraws «now playing» on pause or stop, and scrobbles when a song ends or is skipped.
- Update checks use the releases of this fork.

## [0.2.1] - 2026-12-23

### Added
- A dedicated Playlists button in the sidebar opens a searchable, sortable list of
  Apple Music playlists. For playlists without artwork, Juniper shows a music
  note until the first song is added, then a gradient with the playlist name.
- Right-click Playlists or press Shift+F10 to choose New playlist or Restore playlist.
  When a saved track list is available for the current account, Restore playlist creates
  a private Apple Music copy in the saved order. The copy does not inherit the original
  link or followers.
- Edit playlist names and descriptions, add selected songs, albums, playlists, or
  the queue, and confirm duplicate additions.
- Drag songs directly in an editable playlist to save their order. The song menu can also
  move a song up or down or remove a single copy without removing it from the library.
- Settings → Playback → Loudness normalization offers Quiet (−19 LUFS), Normal (−14 LUFS),
  and Loud (−11 LUFS). It is off by default, uses the bundled Native Core, and skips live radio.

### Changed
- Playlists and the song picker share a five-minute cache of playlist names and
  covers. Right-click Playlists and choose Refresh list to sync immediately.
- Removing a playlist from the Apple Music library now requires an explicit menu
  action and confirmation showing the playlist name. The checkmark shortcut is gone.
- Settings → General → Updates now offers a manual check alongside daily checks. Choose
  Update and restart to download a compatible release and verify its SHA-256 checksum.
  Juniper attempts to roll back if installation or startup fails.
- The release workflow packages the player and AAC-enabled Native Core together and
  attaches the full Windows ZIP and its SHA-256 checksum to the draft release.

## [0.2.0] - 2026-12-20

### Added
- A settings file that does not parse is kept as `settings.corrupt-<time>.json` instead of
  being overwritten by defaults, and the window says so once.
- `docs/plugin-manifest.schema.json`, a JSON Schema of `plugin.json` for editors and CI.
- Continuous integration on Windows and Linux, and a release workflow for `v*` tags.
- Settings → General → Updates: once a day Juniper asks GitHub whether a newer release is out
  and links to its page. Nothing is downloaded or installed. On by default; the switch turns it off.
- Settings → Extensions → Artist data: a switch for each service (Yandex Music, Spotify).
- Settings → Playback → Crossfade (off by default, 2–12 s): the end of a song fades out and
  the next one fades in, also after a skip during the fade or when a Listen Together host
  moves on. Native Core plays one song at a time, so the two do not overlap.
- A sleep timer in the player's menu: stop at the end of the song, or pause after 15 to
  90 minutes. It lasts until it fires or the app closes.
- Settings → General → Keyboard shortcuts: each hotkey can be changed, turned off or reset.
  A new one must use Ctrl or Alt (or be F1–F12 or Space), may not be one text fields edit
  with, and may not belong to another action. Ctrl+F still opens search unless it is given to
  something else.
- Settings → General → Queue and history: export the queue, recent listening and play counts
  as JSON (song details only, no audio) to a file or the clipboard, and import such an export
  from the clipboard: its songs go to Up Next and its history joins this one.
- Screen readers hear the names, roles and states the interface gives its controls
  (`aria-label`, `role`, slider values, pressed, selected, expanded, disabled).

### Changed
- Home has a dedicated sign-in screen. Search uses Ctrl+Tab to switch sources; Tab and
  Shift+Tab move through controls. Extension cards distinguish enabling from deleting files.
- Native Core and the catalog recover automatically from temporary connection failures.
  An interrupted song resumes after a short outage; paused tracks stay paused.
- External package rescans run off the UI thread, notice changes in nested assets and reuse
  unchanged versions. Active playback no longer copies the entire extension settings map.
- Settings carry a `schema_version`; every migration of older files is in one place.
- A settings file from a newer version of Juniper is left untouched for the session.
- The plugin developer guide and the packaging script are part of the repository again.
- An artist data service that fails rests for a while, longer after each failure; one whose
  answers stop reading as expected three times in a row is off until restart.

### Fixed
- Opening Juniper twice during startup now queues activation until the window is ready.
- Listen Together protects the guest's own Up Next during autosave and on exit.
- Escape dismisses extension details, sign-in and confirmation dialogs. Tab stays in the dialog.
- Ctrl+Enter on a radio result no longer interrupts playback. Plugin Play/Pause commands
  handle buffering consistently with the Windows media controls.
- Tab reaches every control with a `tabindex` (the seek and volume sliders, list rows) and
  passes over hidden ones; Shift+Tab goes back; Enter and Space activate focused options,
  menu items and tabs as they do buttons.
- Video covers and the moving starfield stop when Windows' "Animation effects" are off, as
  the rest of the interface already did; before, only the Animations switch stopped them.
- A page scrolled to its end keeps its bottom padding: the names under the last home shelf
  sat on the window's bottom edge, half cut off.
- No thin line under the cards of a home shelf: the cards that do not fit its row started
  right at its clipped edge, and the edge's anti-aliasing showed the top of their covers.
- No strip of another colour along the top (or left) edge of covers and pictures between
  pixels, as after a touchpad scroll or at 125 % or 150 % scaling: the GPU filled that pixel
  row from the picture's opposite edge.

### Removed
- An unused English entry («Пароль») and two unused methods of the artist favourites.

## [0.1.0]

The state of `main` up to commit `7af6a00`: the native Blitz player for Windows 11 x64 with
Apple Music playback through Native Core, the library, search, artist pages, synchronized lyrics
(Apple Music TTML, Spicy Lyrics, LRCLIB) with the Beautiful Lyrics and Spicy presets, the
full-window lyrics stage, radio, themes, Liquid Glass, the plugin API with its catalogue,
Listen Together, Discord Rich Presence, and the Russian and English interface.

[Unreleased]: https://github.com/Sulfurite/JuniperMusic/compare/v0.2.1...HEAD
[0.2.1]: https://github.com/Sulfurite/JuniperMusic/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/Sulfurite/JuniperMusic/compare/7af6a00...v0.2.0
[0.1.0]: https://github.com/Sulfurite/JuniperMusic/tree/7af6a00
