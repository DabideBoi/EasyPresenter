# Assets

## General MIDI Sound Bank

`src/music.rs` synthesises MIDI hymns at runtime. It requires a General MIDI
SoundFont (.sf2) file placed at the path returned by `music::bank_path(data)`.

### Recommended bank

**GeneralUser GS** by S. Christian Collins  
Licence: free for any use, including commercial (see the licence text bundled
with the download).  
Size: ~31 MB  
Stable direct download:

```
https://github.com/gleitz/midi-js-soundfonts/releases/download/v0.1.1/GeneralUser_GS_v1.471.sf2
```

This URL is recorded in `music::BANK_URL`.

The bank is **not** committed to the repository. Download it once and place it
in the application data directory before first use.
