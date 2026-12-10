# Library sync fixes
- **Launcher games stay in step.** A game whose shortcut or folder moved in its launcher now gets the new one in Rubylight, and a renamed game follows — unless you edited the app yourself, in which case it becomes yours and no sync rewrites or removes it.
- **Steam edits are kept.** An app edited by hand in the app library file (a changed command or a cover you picked) is no longer overwritten or deleted by the Steam sync; it becomes your app instead.
- **Quieter Steam checks.** A game still downloading no longer restarts a full Steam library sync every 30 seconds; installs, removals, shortcuts and collections are still picked up promptly.
- **Faster cover preparation.** One sync now downloads at most a few covers and stops after a bounded time, carrying on with the rest on the next pass instead of holding everything up.
- **Old covers are cleaned up.** Cover files for games no longer in the library are removed periodically and when an app is deleted, instead of accumulating forever.
- **A replaced launcher cover is picked up.** When a launcher changes a game's box art, the new art replaces the old converted cover rather than the first one sticking forever.
- **SteamGridDB asks less, and more carefully.** Apps that are not recognisably games are no longer sent to SteamGridDB for covers, a renamed app is looked up again right away, and the requests no longer say which Rubylight version you run.
- **Fewer duplicate and missed games.** An Epic game read from both the old and new launcher data is added once, an Xbox game whose first listed program starts nothing now uses the next one that does, and the Add games list reuses a recent scan instead of rescanning every time.
