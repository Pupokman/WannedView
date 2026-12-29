# Wanned View 9.0.1 · Windows x64

[Русский](#русский) · [English](#english)

## Русский

В некоторых MP4 видео останавливалось через пару секунд с сообщением «Ошибка звуковой дорожки». Хватало крошечной погрешности в метках времени AAC, даже если сам звук был в порядке.

- Плеер теперь отличает погрешность в метках времени от настоящего перерыва в записи. Если в звуке есть пауза, после неё речь остаётся в такт с видео. Это работает и при перемотке в середину паузы.
- Если повреждён один звуковой пакет, на его месте будет короткая тишина. Дальше звук продолжится с той же дорожки.
- Если дорожку прочитать не удаётся, плеер пробует следующую. При смене дорожки в заголовке окна появится подсказка. Если ни одна не подошла, видео продолжится без звука.
- Файлы MP4 и MOV теперь открываются, даже если в них повреждено описание звуковой дорожки. Когда в файле есть другая исправная дорожка, плеер выбирает её.

Чтобы обновиться, закройте Wanned View и запустите **WannedView-9.0.1-Setup-x64.exe**. Удалять предыдущую версию не нужно.

## English

Some MP4 files stopped playing after a few seconds with an audio track error. A tiny discrepancy in the AAC timestamps could trigger it even when the audio itself was intact.

- The player now tells timestamp rounding errors apart from actual gaps in the recording. Speech stays in sync after a gap, even if you seek into the middle of it.
- A damaged audio packet leaves a brief moment of silence. Playback then continues on the same track.
- If the player can’t decode the track, it tries the next one. The window title tells you when the track changes. If none of the tracks work, the video keeps playing without sound.
- MP4 and MOV files now open even if an audio track’s description is damaged. If the file contains another working track, the player selects it.

To update, close Wanned View and run **WannedView-9.0.1-Setup-x64.exe**. You can install it over the previous version.

[9.0.0 · Русский / English](https://github.com/Pupokman/WannedView/releases/tag/v9.0.0)
