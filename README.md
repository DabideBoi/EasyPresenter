# EasyPresenter

Shows Bible verses and hymns on the church projector. You control it from a phone, and people can follow along on their own phones.

It can:

- find a verse by its reference (John 3:16) or by words from it
- show it on the projector, in English (KJV) and Tagalog (Ang Biblia 1905)
- be controlled from a phone
- let others follow along on their phones
- show hymns, and play their accompaniment on the church computer
- show Canva designs and YouTube videos (these two need internet)
- show your own pictures and videos
- show musicians the whole song with its chords
- show the Greek or Hebrew words behind a verse, and their meanings

## Before you start

**You need Chromium.** It draws the projector screen.

- **Ubuntu:** the program uses Ubuntu's snap Chromium. If it is missing, open a terminal and type `sudo snap install chromium`.
- **Windows:** the program uses Chromium if it is installed, otherwise Microsoft Edge, which Windows already has.

**The first start needs internet**, once, to download the Bible. After that it works without internet. Phones still need to be on the same Wi-Fi as this computer.

## Start it

1. Start the program.
   - **Ubuntu:** open a terminal in the program's folder and type `./easypresenter`.
   - **Windows:** double-click `easypresenter.exe`.
2. **Windows only:** if the firewall asks, tick **Private networks** and choose **Allow access**. Without this, phones cannot connect.
3. Wait until the window shows the addresses. Keep this window open.

## The first time

This computer has one screen as far as it knows, so a few seconds after every start the projector covers the program's window. You therefore work from your phone.

1. A browser opens on this computer. If it does not, type the address after "First choose the PIN" into a browser on this computer.
2. The browser may cover the program's window. Press **Alt+Tab** until you see it, copy down the **Control page** and **Follow along** addresses, then press **Alt+Tab** back to the browser before you choose the PIN.
3. Choose a PIN of 4 to 8 digits. This works only on the church computer itself, not from a phone.
4. The projector window opens. On your phone, open the Control page address and type the PIN.
5. Save that page to the phone's home screen or bookmarks.
6. If the projector is on the wrong screen, pick the right one on the control page. The program remembers it.

The address can change if the router gives the computer a new one. Reserving the computer's address in the router prevents this.

## Every week

1. Start the program. The projector window opens by itself.
2. On your phone, open the saved page. If it does not open, press **Alt+Tab** on the computer before the service to see the program's window and the address.
3. Give others the **Follow along** address, also shown in that window. They can read but cannot change anything.

## Hymns

**Import them once.** On the control page open **Settings**, then **Import hymns**. It brings in the Baptist Hymnal hymns from HymnSite, and the sounds for the music (32 MB). This needs internet, this once, and takes an hour or more, because HymnSite is asked for one file at a time. You may close the page meanwhile. You can stop it and continue later.

- **Find a hymn:** choose **Hymns**, then type words from its title. To search the words of the hymns as well, press **Lyrics** beside the search box. Hymns are marked **HYMN**.
- **Show it:** tap it, then **Show on projector**. **NEXT** and **BACK** move through the stanzas and the refrain. You move the words yourself; they do not follow the music.
- **Music:** buttons appear below BACK and NEXT for hymns that have music. Choose the number of verses and piano or organ, then **Play**. The sound comes from the church computer. The line above the buttons says whether it is really playing. **BLANK**, **NEXT** and **BACK** leave it running; showing something else stops it.
- **Your own songs:** **+ New song** (with **Hymns** chosen), or **Edit song** under a preview. Leave a blank line between stanzas, start each with `1.` `2.` `3.`, and start the refrain with `Refrain:`. Chords go in square brackets: `[G]Amazing [C]grace`.
- **Deleting:** an imported hymn that you delete comes back at the next import.
- **Musicians:** they open the Follow along address with `musicians` added at the end.

Nobody has yet judged how loud the music sounds on church speakers. Try it before a service.

## Other translations

The **Bible** and **Also show** lists also have AMP, ESV, NASB, LSB and MBBTAG. A passage in one of these is fetched from Bible Gateway the first time you preview or show it, which needs internet, and is then saved on the church computer. The program asks for at most one page every 15 seconds, and says how long you are waiting. Without internet, an unsaved passage is not shown: you are asked whether to use KJV or ADB1905 instead. Searching by words still looks in KJV and ADB1905.

**At most 250 verses of each are saved, and never a whole book.** These translations are copyrighted, and their publishers allow only limited quotation without written permission. When the 250 are full, the verses used longest ago make room for new ones. A few verses, such as John 5:4, are left out by some modern editions: the rest of the passage is shown, and the control page says which verse the translation leaves out. If a publisher permits your church to keep a full copy, import it under **Settings**, **Saved translations**, and write down who gave the permission. The file is a JSON list like `[{"book": 43, "chapter": 3, "verse": 16, "text": "..."}]`, with books numbered 1 to 66.

## Greek and Hebrew

After the first start the program downloads the Greek and Hebrew words (about 110 MB) by itself, while you use it. The control page shows how far it is. If it does not finish, it tries again at the next start.

The search box looks in one place at a time. The buttons under it choose which: **Bible**, **Dictionary** or **Hymns**. It starts on **Bible** and remembers your last choice. In **Dictionary** type an English word (love), the Greek or Hebrew word in English letters (agape) or a Strong's number (G26).

Tap a verse, then **Greek words** or **Hebrew words**. Tap a word to read its meaning, and **Show on projector** to put it on screen. **NEXT** and **BACK** move through a long meaning. Who made the words and dictionaries is listed under **Settings**, **About and credits**.

## Canva and YouTube

These two need internet. Under **Add media** on the control page, press **Canva** or **YouTube**, paste the link, give it a name if you like, and press **Show**. The projector changes only when the page is ready, which takes a few seconds; if it cannot be loaded, the projector keeps what it was showing and the page says why.

- **Canva:** **NEXT** and **BACK** move the slides. For a private design press **Sign in to Canva** first, before the service, because the sign-in page appears on the church screens. Then type your login on the church computer. Phones following along see the slide.
- **YouTube:** nothing plays until you press **Play**. **Pause** and **Go to** (for example `1:30`) work too. Adverts may appear. When the video ends, the projector turns black. Phones following along are told to watch the main screen.
- **Show again:** if the projector window was closed, or the program was restarted, press it to put the item back.

## Lining up a service

Press **Add to queue** beside **Show**, under a verse preview, a hymn preview, a definition, a Canva or YouTube link, or a file. The queue can be prepared before the service and is still there after a restart. It holds 200 items.

- **See it:** press **Queue** at the top of the control page. Use **▲** and **▼** to change the order, **✕** to remove one item, and **Clear all** to empty it. **▲ Search** takes you back.
- **During the service:** press **Next** at the top, which names the item it will show. It follows the item you last showed from the queue. **NEXT** and **BACK** at the bottom still move inside the item on screen. You can also tap any item in the queue.
- A video still waits for **Play**, and hymn music never starts by itself.
- If an item cannot be shown (a deleted song, no internet), the page says why. Press **Next** again to go on.

Two hymns with the same title are shown with the name of their tune.

**Before church, with internet:** add the passages in AMP, ESV, NASB, LSB or MBBTAG to the queue at home. The program saves them in queue order, one request at a time, and each row changes from **needs internet** to **ready offline**. Leave it running until they all have. The limit still holds: at most 250 verses of each translation are saved, however long the queue is, so a passage that does not fit stays **needs internet**.

## Your own pictures and videos

Under **Add media**, press **Local file**, choose a picture or video on the phone or computer you are holding, give it a name if you like, and press **Add**. It is copied to the church computer, so showing it later needs no internet. Keep the page open until the copy is finished. **Cancel** stops it.

- **What is accepted:** JPG and PNG pictures, MP4 and WebM videos, up to 4 GB each, as long as 1 GB stays free on the disk. iPhone HEIC pictures and MOV videos are not: send pictures as JPG (on the iPhone: Settings, Camera, Formats, Most Compatible), and save or convert videos as MP4 first.
- **Show:** files already copied are listed there. A picture fills the screen. A video waits until you press **Play**; **Pause** and **Go to** work too, and the projector turns black when it ends. **BLANK** pauses it where it is. The line under "On screen" says whether it is really playing, and if the projector's browser cannot play it.
- **Delete** removes the copy from the church computer. The file that is on the projector cannot be deleted.
- Phones following along see a picture; for a video they are told to watch the main screen.
- **Add to queue** puts a file in the queue, where it shows like any other item. Deleting a file leaves its queue entry, marked as deleted, for you to remove or replace.

**The daily backups do not contain your pictures and videos.** They are in the `files` folder next to the backups; keep your own copies.

## To stop

1. Close the projector from the control page's settings.
2. Press **Ctrl+C** in the program's window.

Do not close the program's window instead: on Windows the projector can then stay open. If that happens, click the projector and press **Alt+F4**.

## If something is wrong

- **"The first start needs internet":** connect to the internet and start again.
- **"Port 7777 is already in use":** the program is probably running already. Look for the window that is already open (**Alt+Tab**).
- **"Cannot use the library":** check that the disk is not full. Daily copies are in the `backups` folder.
- **No projector window:** install Chromium (see above), then start the program again.
- **Phones cannot connect:** check they are on the same Wi-Fi. On Windows, check that the firewall allows the program on private networks.
- **The address shows 127.0.0.1:** the computer was not on a network. Connect it, then start the program again.

Your settings and Bibles are kept in `~/.local/share/easypresenter` (Ubuntu) or `%LOCALAPPDATA%\EasyPresenter` (Windows). The `backups` folder inside holds up to seven daily copies, and one from before the last hymn import (`library-before-import.db`).

## About the Windows version

It has not been proven on a real Windows computer yet. It was only tried with Wine, which imitates Windows. Try it well before relying on it in a service.

## Credits

- Hymns: [HymnSite](https://www.hymnsite.com), which says its texts and MIDI files are from public-domain sources.
- Music sounds: [GeneralUser GS](https://github.com/mrbumpy409/GeneralUser-GS) by S. Christian Collins.
- Search topics: [OpenBible.info](https://www.openbible.info), used under [CC BY](https://creativecommons.org/licenses/by/4.0/).
- Greek and Hebrew: [STEPBible.org](https://STEPBible.github.io/STEPBible-Data), Tyndale House Cambridge, used under [CC BY 4.0](https://creativecommons.org/licenses/by/4.0/).
- Hebrew meanings: Strong's dictionary, data by [Open Scriptures](https://github.com/openscriptures/strongs), CC BY-SA.
- Bible text files: [scrollmapper/bible_databases](https://github.com/scrollmapper/bible_databases).

## For programmers

`scripts/build.sh` (needs Docker) writes `dist/easypresenter` and `dist/easypresenter.exe`. Options: `easypresenter [--data DIR] [--port N] [--no-projector]`.
