# Assets

## General MIDI Sound Bank

`src/music.rs` synthesises MIDI hymns at runtime. It requires a General MIDI
SoundFont (.sf2) file placed at the path returned by `music::bank_path(data)`.

### Recommended bank

**GeneralUser GS** v2.0.3 by S. Christian Collins  
Size: 32,319,396 bytes (about 32 MB)  
Project: https://github.com/mrbumpy409/GeneralUser-GS  
Direct download, pinned to one commit (recorded in `music::BANK_URL`):

```
https://raw.githubusercontent.com/mrbumpy409/GeneralUser-GS/684543d5e5efaef08d02be50dcda8d552478fa60/GeneralUser-GS.sf2
```

Licence: GeneralUser GS License v2.0 (`documentation/LICENSE.txt` at that commit):

> You may use GeneralUser GS without restriction for your own music creation,
> private or commercial. This SoundFont bank is provided to the community free of
> charge. Please feel free to use it in your software projects, and to modify the
> SoundFont bank or its packaging to suit your needs.

The same licence notes that the author cannot be certain where every sample
originally came from, and asks:

> If you plan to feature GeneralUser GS on your own website, please do not link
> directly to my download files. Either link to my website, or provide your own
> local copy instead.

Author's website: http://www.schristiancollins.com

The bank is **not** committed to the repository. Download it once and place it
at `music::bank_path(data)` (`GeneralUser_GS.sf2` in the application data
directory) before first use.
