# Privacy fixes
- **Crash dumps no longer pile up forever.** On startup Rubylight removes all but the newest five crash dumps in its crashes folder, and any dump older than 90 days, keeping the folder bounded.
- **The privacy page now lists SteamGridDB.** Covers fetched with your SteamGridDB key are documented like every other outside contact: what is sent, where, and that the key stays off by default.
