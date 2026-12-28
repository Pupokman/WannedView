# Wanned View 9.0.0 · Windows x64

[Русский](#русский) · [English](#english)

## Русский

Досмотрели серию и хотите включить следующую? Нажмите **PgDn**. Плеер сам найдёт её в папке. Если там лежат серии 1, 2 и 10, после первой включится вторая. Чтобы дальше они шли подряд, нажмите **N**.

### Видео и плейлисты

- **Ctrl+O** в плеере открывает сразу несколько файлов. Их можно и перетащить в окно. **Ctrl+S** сохраняет очередь в M3U8. Плеер читает локальные M3U и M3U8. В плейлисте автопереход уже включён.
- **PgUp** возвращает к предыдущему файлу, **L** ставит текущий на повтор. Работают и мультимедийные клавиши.
- **I** оставляет закладку на шкале. Нажмите ещё раз на том же месте, чтобы убрать её. Клавиши `,` и `/` переключают закладки. В одном файле можно отметить до 32 мест.
- Если в просмотрщике включена история, плеер запоминает, где вы остановились. Это работает для видео и музыки от одной минуты. Первые 5 и последние 10 секунд не запоминаются. Очистка истории удаляет позиции, а закладки остаются.
- **Ctrl+←/→** перематывает на 30 секунд, **Shift+←/→** — на секунду. **Home** возвращает в начало, **End** переносит к последним 10 секундам.

### Окно и цвета

Окно подбирает размер под пропорции видео и свободное место на мониторе. Пока тянете за край, воспроизведение продолжается. **F11** в плеере оставляет окно поверх остальных.

Нажмите **F12**, чтобы поменять цвет кнопок, шкалы и фона. Есть шесть готовых тем. Свой цвет можно выбрать мышью или ввести в HEX. Настройки общие для фотографий, видео и музыки.

### Звук и субтитры

- Если в фильме тихие диалоги, попробуйте режим «Речь». Клавиша **X** переключает звуковые профили. В меню по правой кнопке есть «Бас», «Ночь» и восьмиполосный эквалайзер от 63 Гц до 8 кГц. Плеер сохраняет настройки. По умолчанию обработка выключена.
- Добавили AU и SND с целочисленным PCM, плавающей точкой, A-law и µ-law. В этих файлах работает перемотка. Если в аннотации указаны исполнитель и название, они появятся в заголовке окна.
- Доработали декодирование Opus и исправили обработку крупных пакетов с несколькими кадрами.
- Субтитры можно перетащить прямо на видео. SRT, ASS, SSA и M3U читаются в UTF-8, UTF-16 с BOM и Windows-1251. Для VTT и M3U8 нужен UTF-8.

### Фотографии

Закрепите первый снимок клавишей **B**, откройте второй и нажмите **Shift+B**. Тяните границу мышью, чтобы увидеть, что изменилось после обработки. **Shift+H** поворачивает границу, двойной щелчок по ней возвращает её в центр.

Если размеры снимков совпадают, **Shift+D** покажет разницу с усилением ×8, число изменившихся пикселей и максимальную разницу по каналам, включая прозрачность. **Esc** закрывает сравнение. Исходные файлы остаются без изменений.

Исправили подбор размера для JPEG с поворотом по EXIF. При открытии больших PNG и BMP теперь можно обрабатывать одни строки изображения, пока читаются следующие.

### Vulkan Video

На совместимых видеокартах кадры H.264, HEVC, AV1 и VP9 остаются в видеопамяти на пути от декодера до вывода. Ускорили подготовку пакетов H.264. При переключении файлов плеер повторно использует уже запущенный Vulkan.

В тесте H.264 4K на RTX 4090 получили **200 кадров/с** у Wanned View и **174 кадра/с** у FFmpeg 9.1. Это медианы пяти прогонов по 300 кадров, включая запуск и завершение процесса. Оба декодера работали через Vulkan без показа видео на экране, звука и субтитров. [Условия и результаты](https://github.com/Pupokman/WannedView/blob/v9.0.0/TESTS-9-RU.md).

Для обновления запустите **Setup**. Для запуска без установки распакуйте **Portable** целиком и откройте `WannedView7.exe`. Имя оставили прежним, чтобы работали старые ярлыки и привязки файлов.

## English

Finished an episode? Press **PgDn** to play the next one in the folder. If the folder contains episodes 1, 2 and 10, the player picks 2 after 1. Press **N** to keep playing through the folder automatically.

### Video and playlists

- Press **Ctrl+O** in the player to select several files, or drop them into the window. **Ctrl+S** saves the queue as M3U8. The player reads local M3U and M3U8 playlists and advances automatically through them.
- **PgUp** returns to the previous file. **L** repeats the current file. You can also use your keyboard’s media keys.
- **I** adds a bookmark to the timeline. Press it again at the same spot to remove the mark. Use `,` and `/` to move between bookmarks. Each file can have up to 32.
- With history enabled in the viewer, videos and music at least a minute long resume where you stopped. The player skips the first five and last ten seconds when saving a position. Clearing history removes resume positions and keeps your bookmarks.
- **Ctrl+Left/Right** skips 30 seconds. **Shift+Left/Right** skips one second. **Home** jumps to the start and **End** to the last ten seconds.

### Window and colors

The player sizes the window to match the video’s aspect ratio and the available desktop space. Playback continues while you drag a window edge. Press **F11** in the player to keep it on top.

Press **F12** to change the colors of the buttons, timeline and background. Choose one of six themes, pick a color or enter a hex value. The viewer and player share the same colors for photos, videos and music.

### Sound and subtitles

- If dialogue is hard to hear, try the Speech profile. Press **X** to cycle sound profiles. Right-click for Bass, Night and an eight-band equalizer covering 63 Hz to 8 kHz. The player remembers your settings. Processing is off by default.
- Added AU and SND playback with integer PCM, floating point, A-law and µ-law audio. You can seek through these files and see the artist and title in the window title bar when the annotation includes them.
- Improved Opus decoding and fixed playback of large packets containing multiple frames.
- Drop subtitles onto a playing video. SRT, ASS, SSA and M3U accept UTF-8, UTF-16 with a byte order mark and Windows-1251. VTT and M3U8 require UTF-8.

### Photos

Pin the first photo with **B**, open the second and press **Shift+B**. Drag the divider to compare an edit with the original. **Shift+H** rotates the divider. Double-click the divider to center it.

For photos with matching dimensions, **Shift+D** amplifies differences by 8× and shows the changed pixel count and largest channel difference, including alpha. Press **Esc** to exit. Comparison leaves the originals untouched.

Fixed preview sizing for JPEGs rotated using EXIF orientation. When opening large PNG and BMP files, the viewer can now process rows while reading the next ones.

### Vulkan Video

On compatible GPUs, H.264, HEVC, AV1 and VP9 frames stay in GPU memory from decoding through presentation. The player prepares H.264 packets faster and reuses the Vulkan instance across files in the queue.

In a 4K H.264 test on an RTX 4090, Wanned View reached **200 fps** and FFmpeg 9.1 reached **174 fps**. These are medians of five runs of 300 frames each, including process startup and shutdown. Both used Vulkan with display, audio and subtitles disabled. [Raw results](https://github.com/Pupokman/WannedView/blob/v9.0.0/Vulkan-H264-9.csv).

Run **Setup** to update. For a portable copy, extract the entire **Portable** ZIP and open `WannedView7.exe`. The filename stays the same so existing shortcuts and file associations keep working.
