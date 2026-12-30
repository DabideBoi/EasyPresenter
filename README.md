# EasyPresenter

Shows Bible verses on the church projector. You control it from a phone, and people can follow along on their own phones.

It can:

- find a verse by its reference (John 3:16) or by words from it
- show it on the projector, in English (KJV) and Tagalog (Ang Biblia 1905)
- be controlled from a phone
- let others follow along on their phones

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

## The first time: choose the PIN and the screen

1. A browser opens on this computer. If it does not, type the address after "First choose the PIN" into a browser on this computer.
2. Choose a PIN of 4 to 8 digits. This works only on the church computer itself, not from a phone.
3. The projector window opens. If it is on the wrong screen, pick the right screen on the control page. The program remembers it.

If the computer has only one screen, the projector covers it. Carry on from a phone.

## Every week

1. Start the program. The projector window opens by itself.
2. On your phone, open the **Control page** address shown in the program's window, and type the PIN.
3. Give others the **Follow along** address. They can read but cannot change anything.

To stop, go to the program's window and press **Ctrl+C**.

## If something is wrong

- **"The first start needs internet":** connect to the internet and start again.
- **"Port 7777 is already in use":** the program is probably running already. On Windows its window may close at once; look for the one that is already open.
- **No projector window:** install Chromium (see above), then start the program again.
- **Phones cannot connect:** check they are on the same Wi-Fi. On Windows, check that the firewall allows the program on private networks.
- **The address shows 127.0.0.1:** the computer was not on a network. Connect it, then start the program again.

Your settings and Bibles are kept in `~/.local/share/easypresenter` (Ubuntu) or `%LOCALAPPDATA%\EasyPresenter` (Windows). The `backups` folder inside holds up to seven daily copies.

## About the Windows version

It has not been proven on a real Windows computer yet. It was only tried with Wine, which imitates Windows. Try it well before relying on it in a service.

## Credits

- Search topics: [OpenBible.info](https://www.openbible.info), used under [CC BY](https://creativecommons.org/licenses/by/4.0/).
- Bible text files: [scrollmapper/bible_databases](https://github.com/scrollmapper/bible_databases).

## For programmers

`scripts/build.sh` (needs Docker) writes `dist/easypresenter` and `dist/easypresenter.exe`. Options: `easypresenter [--data DIR] [--port N] [--no-projector]`.
