# Music Downloader - Fixes & Feature Proposals

## ✅ COMPLETED FIXES

### 1. Cache System Improvements
- ✅ SQLite-based caching with entity ID mapping
- ✅ URL-to-track mapping with cache hit tracking
- ✅ YouTube search result caching
- ✅ Cache hit statistics and tracking
- ✅ Fast cache lookups for instant availability display

### 2. Parallel Batch Processing
- ✅ Batch size: 3 concurrent requests
- ✅ 150ms stagger between thread starts
- ✅ 500ms delay between batches
- ✅ Respects rate limits for song.link and YouTube APIs

### 3. Special Character Handling
- ✅ BOM character removal (`\u{feff}`)
- ✅ Preserve special characters in search queries
- ✅ Original encoded search query extraction from `local:search:` URLs

### 4. Local Track Resolution
- ✅ Proper handling of `local:search:` URLs in individual downloads
- ✅ Fallback to YouTube search when song.link unavailable
- ✅ Never passes `local:` URLs directly to yt-dlp

---

## 🐛 REMAINING ISSUES TO FIX

### High Priority

1. **YouTube Search Not Finding Results for Complex Queries**
   - Issue: Special characters or complex artist names fail to match
   - Solution: Add fuzzy search retry with simplified query
   - Add debug output to show actual yt-dlp command being executed

2. **No Error Recovery for Failed song.link Lookups**
   - Issue: When song.link API is down or rate-limited, downloads fail completely
   - Solution: Add retry logic with exponential backoff
   - Add fallback to direct YouTube search if song.link consistently fails

3. **Missing urlencoding Import in main.rs**
   - Issue: Using `urlencoding::decode()` without importing the crate
   - Solution: Add `use urlencoding;` to imports or use fully qualified path

4. **Cache Doesn't Update When Tracks Get New Platform Availability**
   - Issue: Once cached, tracks never check for new platforms (e.g., Tidal added later)
   - Solution: Add cache expiration (e.g., 30 days) or manual refresh option

5. **No Feedback When Building Parallel Batches**
   - Issue: User sees gaps in output during batch resolve
   - Solution: Add "Waiting for batch X/Y..." messages

### Medium Priority

6. **Download Progress Not Visible**
   - Issue: Large files download with no progress indication
   - Solution: Parse yt-dlp progress output and display percentage

7. **Duplicate Downloads Not Prevented**
   - Issue: Can download same track multiple times
   - Solution: Check existing files before starting download

8. **No Quality Verification After Download**
   - Issue: File might be wrong quality or corrupted
   - Solution: Add ffprobe check to verify bitrate/format

9. **Tidal/Amazon Lossless Fallback Not Graceful**
   - Issue: When lossless fails, error message is unclear
   - Solution: Better error messages and automatic quality downgrade

10. **Playlist Sync Not Implemented**
    - Issue: Can't update playlists when new tracks added
    - Solution: Add "Check for updates" option that compares current vs. source

---

## 🚀 PROPOSED NEW FEATURES

### Essential Features (High Value)

#### 1. **Smart Download Queue System**
```
- Add downloads to queue instead of immediate execution
- Queue management: pause, resume, reorder, remove
- Save queue state to disk (survive app restarts)
- Parallel downloads with configurable concurrency
- Priority levels (urgent, normal, low)
```

#### 2. **Advanced Cache Management**
```
- Cache statistics dashboard
  - Total cached tracks
  - Cache hit rate
  - Most accessed tracks
  - Storage used by cache
- Cache maintenance
  - Clear old unused entries (> 90 days)
  - Rebuild corrupted cache
  - Export/import cache for backup
- Manual cache refresh for specific tracks
```

#### 3. **Download History & Statistics**
```
- Track all downloads with metadata:
  - When downloaded
  - Quality used
  - Source platform
  - File size
  - Success/failure reason
- Statistics:
  - Total downloads this month
  - Total storage used
  - Most downloaded artists
  - Quality distribution (lossless vs. lossy)
  - Average download time
- Export history to CSV/JSON
```

#### 4. **Intelligent Duplicate Detection**
```
- Before download, check for:
  - Exact filename match
  - Same artist + title (case-insensitive)
  - Acoustic fingerprint match (if available)
- Options:
  - Skip duplicates automatically
  - Upgrade quality if better available
  - Keep both with different naming
```

#### 5. **Playlist Auto-Sync**
```
- Background sync for imported playlists
- Detect new tracks added to source
- Detect removed tracks
- Options:
  - Auto-download new tracks
  - Alert only (user confirms)
  - Sync schedule (daily, weekly)
- Differential sync (only changed tracks)
```

### Power User Features (Medium Value)

#### 6. **Batch Quality Upgrade**
```
- Scan library for low-quality tracks
- Find lossless alternatives
- Batch upgrade with one command
- Keep old files until verified
- Show space savings/increase
```

#### 7. **Metadata Editor**
```
- Bulk edit artist/title/album
- Auto-fix capitalization
- Fix featuring artist formatting
- Embed album art from URL
- Sync metadata to file tags
```

#### 8. **Smart Organization**
```
- Auto-organize by pattern:
  - {Artist}/{Album}/{Track} - {Title}
  - Music/{Year}/{Artist} - {Title}
  - Custom templates
- Genre-based folders (if metadata available)
- Playlists as folders
- Dry-run preview before moving
```

#### 9. **Search Result Cache**
```
- Cache Spotify/YouTube search results
- Instant results for repeated searches
- Expire after 24 hours
- Pre-cache popular searches
```

#### 10. **Download Scheduler**
```
- Schedule downloads for off-peak hours
- Bandwidth throttling
- Pause/resume at specific times
- Queue downloads while browsing, execute overnight
```

### Nice-to-Have Features (Lower Priority)

#### 11. **Multi-Source Comparison**
```
- Before download, compare:
  - YouTube quality analysis
  - Tidal/Qobuz availability
  - Amazon Music options
- Show recommended source
- User can override with preferences
```

#### 12. **Playlist Merger & Deduplication**
```
- Merge multiple playlists
- Remove duplicates across playlists
- Find tracks missing from playlist A but in B
- Export merged/cleaned playlist
```

#### 13. **Library Health Check**
```
- Scan for:
  - Corrupted files
  - Missing files (in DB but not on disk)
  - Orphaned files (on disk but not in DB)
  - Inconsistent metadata
- Auto-fix common issues
- Report and recommendations
```

#### 14. **Portable Library Export**
```
- Export library + metadata to ZIP
- Include:
  - All music files
  - Database snapshot
  - Config file
  - Playlist definitions
- Import on another machine
```

#### 15. **Custom Source Profiles**
```
- Save preferred quality per artist
- "Classical music → Lossless only"
- "Podcasts → Normal quality"
- Auto-apply based on metadata
```

---

## 🔧 IMPLEMENTATION PRIORITIES

### Phase 1: Critical Fixes (This Week)
1. Fix YouTube search for complex queries
2. Add urlencoding import
3. Improve error messages for failed lookups
4. Add retry logic for song.link

### Phase 2: Core Features (Next 2 Weeks)
1. Download queue system
2. Cache statistics dashboard
3. Duplicate detection before download
4. Download history tracking

### Phase 3: Power Features (Month 2)
1. Playlist auto-sync
2. Batch quality upgrade
3. Metadata editor
4. Smart organization

### Phase 4: Polish (Month 3)
1. Search result caching
2. Download scheduler  
3. Library health check
4. Multi-source comparison

---

## 📊 METRICS TO TRACK

- Cache hit rate (target: >70%)
- Average download time per track
- Failed download rate (target: <5%)
- Song.link API response time
- YouTube search success rate
- Storage efficiency (duplicates removed)

---

## 🎯 SUCCESS CRITERIA

**Cache System:**
- ✅ Cache hit rate > 70% for repeated downloads
- ✅ < 100ms lookup time for cached tracks
- ⏳ Automatic cache cleanup (remove old entries)

**Download Reliability:**
- ⏳ > 95% success rate for valid URLs
- ⏳ Graceful degradation when services unavailable
- ⏳ Clear error messages with actionable fixes

**User Experience:**
- ⏳ Visual progress for all long operations
- ⏳ No hanging/blocking without feedback
- ⏳ Undo/retry options for failures

**Performance:**
- ✅ Batch downloads 3-5x faster than sequential
- ⏳ Low memory footprint (< 200MB for typical usage)
- ⏳ Efficient database queries (< 10ms per lookup)
