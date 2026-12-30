# EasyPresenter

EasyPresenter shows Bible verses and hymns on a church projector. You control it from a phone, and people can follow along on their own phones.

It can:

- find a verse by its reference (John 3:16) or by words from it
- show it in English (KJV) and Tagalog (Ang Biblia 1905), and in AMP, ESV, NASB, LSB or MBBTAG
- show the Greek or Hebrew words behind a verse, and their meanings
- show hymns, play their accompaniment, and give musicians the whole song with its chords
- show your own pictures and videos, Canva designs and YouTube videos
- line up a whole service in advance

It runs on one computer connected to the projector (the "church computer"). The first start needs internet, once, to download the Bible. After that verses work without internet. Phones only need to be on the same Wi-Fi as the computer.

## Install on Ubuntu

1. **Chromium** draws the projector screen. Use Ubuntu's snap Chromium: if it is missing, open a terminal and type `sudo snap install chromium`.
2. Put the `easypresenter` file in a folder of its own.
3. Open a terminal in that folder and type `./easypresenter`. If it says "Permission denied", type `chmod +x easypresenter` once.

For Windows, see [Windows](#windows).

## The first start

The program downloads the Bible, then its window shows two addresses: **Control page** and **Follow along**. Keep this window open.

If the computer sees only one screen (also when several screens are fed by one splitter), the projector covers the program's window a few seconds after every start. You then work from your phone.

1. A browser opens on the church computer. If it does not, type the address after "First choose the PIN" into a browser there.
2. The browser may cover the program's window. Press **Alt+Tab** until you see it, copy down the two addresses, then press **Alt+Tab** back to the browser.
3. Choose a PIN of 6 to 8 digits (a shorter PIN chosen earlier keeps working). This works only on the church computer, not from a phone. After many wrong tries from any phones, new sign-ins have to wait up to 10 minutes, except on the church computer.
4. The projector window opens. On your phone, open the Control page address and type the PIN.
5. Save that page to the phone's home screen or bookmarks.
6. If the projector is on the wrong screen, pick the right one under **Settings** on the control page. The program remembers it.

To change the PIN, or if it is forgotten, stop the program and start it once with `./easypresenter --new-pin`; every phone then signs in again.

The address can change if the router gives the computer a new one. Reserving the computer's address in the router prevents this.

Meanwhile the program downloads the Greek and Hebrew words (about 110 MB) by itself. The control page shows how far it is. If it does not finish, it tries again at the next start. Then import the hymns, if you want them (see [Songs](#songs)).

## A normal service

1. Start the program. The projector window opens by itself.
2. On your phone, open the saved page. If it does not open, press **Alt+Tab** on the computer until you see the program's window and the address.
3. Give others the **Follow along** address, also shown under **Settings** with a QR code.
4. Find a verse or song in the **Library**, tap it, and press **Go Live**. A tap alone only shows it in **Preview**.
5. **NEXT** and **BACK** move on and back, and tapping a line under **Live** jumps to it. **BLANK** makes the screen black; **UNBLANK** brings it back.
6. To stop, press **Ctrl+C** in the program's window. The projector closes with it. Do not just close the program's window: on Windows the projector can then stay open (click it and press **Alt+F4**).

If the projector window is covered or stuck, press **Close projector**, then **Open projector**, under **Settings**. Closing it shows the desktop on every screen.

## Finding verses

The search box looks in one place at a time: open **Songs**, **Bibles** or **Dictionary** in the **Library**. In **Bibles**, type a reference (John 3:16-21) or words. Choose the translation under **Bible**, and a second one under **Also show**. A long passage is split into several screens.

## Following along, and musicians

Anyone on the church Wi-Fi can open the **Follow along** address. No PIN is needed, and they cannot change anything. They can make the text larger or smaller and switch between light and dark. For a video they are told to watch the main screen.

Musicians open the same address with `musicians` added at the end, and see the whole hymn with its chords.

## Songs

**Import them once.** Under **Settings** press **Import hymns**. It brings in the Baptist Hymnal hymns from HymnSite, and the sounds for the music (32 MB). This needs internet and takes an hour or more, because HymnSite is asked for one file at a time. You may close the page meanwhile. You can stop it and continue later. Do not start it during a service: **BLANK** may answer late while the library is being copied.

- **Find a hymn:** open **Songs** and type words from its title. To search the words of the hymns too, press **Lyrics**. Two hymns with the same title are told apart by the name of their tune.
- **Show it:** tap it, then **Go Live**. **NEXT** and **BACK** move through the stanzas and the refrain. You move the words yourself; they do not follow the music.
- **Music:** hymns that have music get buttons below BACK and NEXT (on a computer screen, under them in **Live**). Choose the number of verses and piano or organ, then **Play**. Nothing plays before that. The sound comes from the church computer, and the line above the buttons says whether it is really playing. **BLANK**, **NEXT** and **BACK** leave it running; showing something else stops it. Try how loud it is before a service.
- **Your own songs:** **+ New** (in **Songs**), or **Edit** in **Preview**. Leave a blank line between stanzas, start each with `1.` `2.` `3.`, and start the refrain with `Refrain:`. Chords go in square brackets: `[G]Amazing [C]grace`.
- **Changed on two phones:** if the song was changed on another phone meanwhile, saving is refused and your words stay in the editor.
- **Deleting:** an imported hymn that you delete comes back at the next import.

## Other translations

AMP, ESV, NASB, LSB and MBBTAG are copyrighted and **are not included**. A passage is fetched by you, from Bible Gateway, the first time you preview or show it; this needs internet. It is then saved on the church computer. The program asks for at most one page every 15 seconds, and says how long you are waiting. Without internet, a passage that was not saved is not shown: the screen keeps what it had, and you are asked whether to use KJV or ADB1905 instead. Searching by words looks in KJV and ADB1905.

**At most 250 verses of each translation are saved, and never a whole book**, because the publishers allow only limited quotation without written permission. When the 250 are full, the verses used longest ago make room. Some modern editions leave out a few verses, such as John 5:4: the rest of the passage is shown, and the control page says which verse is left out.

If a publisher permits your church to keep a full copy, import it under **Settings**, **Saved translations**, and write down who gave the permission. The file is a JSON list like `[{"book": 43, "chapter": 3, "verse": 16, "text": "..."}]`, with books numbered 1 to 66. Do not import a copy during a service: **BLANK** may answer late while the library is being copied.

## Greek and Hebrew

Tap a verse, then **Greek words** or **Hebrew words**. Tap a word to read its meaning, and **Go Live** to put it on screen. **NEXT** and **BACK** move through a long meaning. To look a word up, open **Dictionary** and type an English word (love), the Greek or Hebrew word in English letters (agape) or a Strong's number (G26).

## The service

Press **Add to Service** beside **Go Live**, for a verse, song or definition, a Canva or YouTube link, or a file. The service can be prepared beforehand and is still there after a restart. It holds 200 items.

- It is the **Service** panel on the right (on a phone, the **Service** tab). **▲** and **▼** change the order, **✕** removes one item, and **Clear all** empties it.
- During the service, the **Next** button (on a phone, at the top) names what it will show: the item after the one you last showed from the service. **NEXT** and **BACK** still move inside what is on screen. You can also tap any item.
- A video still waits for **Play**, and hymn music never starts by itself.
- If an item cannot be shown (a deleted song, no internet), the page says why. Press **Next** again to go on.

**At home, with internet:** add the passages in AMP, ESV, NASB, LSB or MBBTAG to the service. The program saves them in service order, and each row changes from **needs internet** to **ready offline**. Leave it running until they all have. The limit of 250 still holds, so a passage that does not fit stays **needs internet**.

## Your own pictures and videos

In the **Library**, open **Pictures & Videos**, choose a picture or video on the phone or computer you are holding, give it a name if you like, and press **Add**. It is copied to the church computer, so showing it needs no internet. Keep the page open until the copy is finished; **Cancel** stops it.

- **What is accepted:** JPG and PNG pictures, MP4 and WebM videos, up to 4 GB each, as long as 1 GB stays free on the disk. iPhone HEIC pictures and MOV videos are not accepted: send pictures as JPG (on the iPhone: Settings, Camera, Formats, Most Compatible), and convert videos to MP4 first.
- **Go Live:** the files already copied are listed there, and can be renamed. A video waits until you press **Play**; **Pause** and **Go to** work too, and the screen turns black when it ends. **BLANK** pauses it where it is. The line under **Live** says whether it is really playing, and if the projector cannot play it.
- **Delete** removes the copy from the church computer. The file on the projector cannot be deleted. A deleted file stays in the service, marked as deleted.

## Canva and YouTube

These two need internet. In the **Library**, open **Canva** or **YouTube**, paste the link, give it a name if you like, and press **Go Live**. The screen changes only when the page is ready; if it cannot be loaded, the screen keeps what it was showing and the control page says why.

- **Canva:** **NEXT** and **BACK** move the slides. For a private design press **Sign in to Canva** first, before the service, because the sign-in page appears on the church screens. Then type your login on the church computer. Phones following along see the slide.
- **YouTube:** nothing plays until you press **Play**. **Pause** and **Go to** (for example `1:30`) work too. Adverts may appear. When the video ends, the screen turns black.
- **Show again:** if the projector window was closed, or the program was restarted, press it to put the item back.

## If something is wrong

- **"The first start needs internet":** connect to the internet and start again.
- **"Port 7777 is already in use":** the program is probably running already. Look for its window (**Alt+Tab**).
- **"Cannot use the library":** check that the disk is not full. See below for the daily copies.
- **No projector window:** install Chromium (see above), then start the program again.
- **Phones cannot connect:** check they are on the same Wi-Fi, not on mobile data. On Windows, check that the firewall allows the program on private networks.
- **The address shows 127.0.0.1:** the computer was not on a network. Connect it, then start the program again.

## Backup and moving to another computer

Everything is kept in `~/.local/share/easypresenter` (Ubuntu) or `%LOCALAPPDATA%\EasyPresenter` (Windows).

- The `backups` folder inside holds up to seven daily copies of the library (your settings, Bibles and hymns), made when the program starts, and one from before the last hymn import (`library-before-import.db`). Each is about 33 MB, like the library itself.
- The backups leave out the saved verses of AMP, ESV, NASB, LSB and MBBTAG, unless a permitted copy was imported; they are fetched again when used.
- **The backups do not contain your pictures and videos.** Those are in the `files` folder; keep your own copies.
- **To go back to a backup:** stop the program, move `library.db` and any `library.db-wal` and `library.db-shm` out of the folder, copy the backup there and rename it `library.db`.
- **To move to another computer:** stop the program, then copy the whole folder to the same place on the new computer. Choose the projector screen again, and sign in to Canva again.

## Windows

The Windows version has not been proven on a real Windows computer. It was only tried with Wine, which imitates Windows. Try it well before relying on it in a service.

1. The program uses Chromium if it is installed, otherwise Microsoft Edge, which Windows already has.
2. Double-click `easypresenter.exe`.
3. If the firewall asks, tick **Private networks** and choose **Allow access**. Without this, phones cannot connect.

## Building it

`scripts/build.sh` (needs Docker) writes `dist/easypresenter` and `dist/easypresenter.exe`. Options of the program: `easypresenter [--data DIR] [--port N] [--no-projector] [--new-pin]`.

`cargo test` runs the tests. `cargo test --test service -- --ignored` runs a whole service without internet; it needs the Bible files in `testdata/`, Chromium, ffmpeg and the `timgm6mb-soundfont` package.

## Credits and licences of the texts

- Bible text: King James Version and Ang Biblia (1905), public domain, in files from [scrollmapper/bible_databases](https://github.com/scrollmapper/bible_databases).
- AMP, ESV, NASB, LSB and MBBTAG: copyrighted by their publishers, not included.
- Hymns: [HymnSite](https://www.hymnsite.com), which says its texts and MIDI files are from public-domain sources.
- Music sounds: [GeneralUser GS](https://github.com/mrbumpy409/GeneralUser-GS) by S. Christian Collins, GeneralUser GS License v2.0.
- Search topics: [OpenBible.info](https://www.openbible.info), used under [CC BY](https://creativecommons.org/licenses/by/4.0/).
- Greek and Hebrew: [STEPBible.org](https://STEPBible.github.io/STEPBible-Data), Tyndale House Cambridge, used under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
- Hebrew meanings: Strong's dictionary, data by [Open Scriptures](https://github.com/openscriptures/strongs), [CC BY-SA](https://creativecommons.org/licenses/by-sa/4.0/).

The same list is on the control page under **About**.
