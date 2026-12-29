<p align="center"><img src="src/logo.png" width="128" height="128" alt="Wanned View 9.0.1"></p>
<h1 align="center">Wanned View 9.0.1</h1>
<p align="center">Просмотрщик изображений и медиаплеер для Windows x64<br>Image viewer and media player for Windows x64</p>

<p align="center"><a href="https://github.com/Pupokman/WannedView/releases/download/v9.0.1/WannedView-9.0.1-Setup-x64.exe"><strong>Установщик · Setup</strong></a> &nbsp; · &nbsp; <a href="https://github.com/Pupokman/WannedView/releases/download/v9.0.1/WannedView-9.0.1-Portable-x64.zip"><strong>Без установки · Portable</strong></a> &nbsp; · &nbsp; <a href="https://github.com/Pupokman/WannedView/releases/download/v9.0.1/WannedView-9.0.1-Source.zip">Полные исходники · Offline source</a></p>
<p align="center"><a href="RELEASE-9.0.1.md">Что нового в 9.0.1 · Release notes</a> &nbsp; · &nbsp; <a href="TESTS-9-RU.md">Проверки · Benchmarks</a> &nbsp; · &nbsp; <a href="#english">English</a></p>

## Русский

Установщик ставит программу для текущего пользователя и сохраняет выбор приложений по умолчанию. Для запуска без установки распакуйте **весь ZIP** и откройте `WannedView7.exe`. Библиотеки и обработчики уже в комплекте. Системные пакеты кодеков устанавливать не нужно. Имя `WannedView7.exe` оставили в версии 9.0, чтобы старые ярлыки и привязки файлов продолжали работать.

### Исправления в 9.0.1

В некоторых MP4 появлялась «Ошибка звуковой дорожки» уже в начале видео. Теперь плеер учитывает погрешности в метках времени AAC и сохраняет синхронизацию после пауз. Если звук на одной дорожке не удаётся прочитать, плеер пробует следующую. Если ни одна не работает, видео продолжает играть без звука.

### Новое в 9.0

Видео продолжает играть, пока вы тянете за край окна. Плеер подбирает размер окна под видео и рабочую область монитора. Нажмите **F12**, чтобы выбрать одну из шести тем или настроить цвета кнопок и шкалы.

В плеере нажмите **Ctrl+O**, чтобы выбрать несколько серий, или перетащите их в окно. **Ctrl+S** сохранит список в M3U8. **PgUp** и **PgDn** переключают файлы. Клавиша **I** ставит закладку на шкале. Чтобы продолжать просмотр с места остановки, включите историю в просмотрщике.

Правый щелчок открывает очередь, закладки, выбор дорожек и восьмиполосный эквалайзер. **X** переключает профили звука. В плеере появились AU и SND. Субтитры SRT, ASS и SSA можно перетащить в окно, в том числе в Windows-1251 или UTF-16 с BOM.

### Фото и изображения

Перетащите папку, архив или файл в окно. Клавиша **G** откроет галерею. Чтобы сравнить две версии снимка, закрепите первую клавишей **B** и перейдите к следующей стрелкой. **Shift+B** покажет оба снимка с подвижной границей. Для изображений одного размера **Shift+D** покажет разницу по каналам RGBA. **Ctrl+K** находит команды по русским и английским словам.

- **Фото и графика.** Просмотр папок и архивов, избранное, слайд-шоу, пипетка и печать. Для больших фотографий сначала загружается уменьшенная копия, при увеличении подгружается оригинал. Кэш соседних кадров ограничен 32 МиБ. Открытый файл, миниатюры и история правок занимают память отдельно.
- **Обработка.** Кадрирование, поворот, изменение размера, экспозиция, фильтры, отмена правок и пакетный экспорт. Для сохранения копии нажмите **Ctrl+Shift+S**. При перекодировании могут потеряться метаданные.
- **Motion Photo.** Нажмите **M**, чтобы посмотреть движение, или **Shift+M**, чтобы извлечь встроенный MP4.

В версии 8.0 просмотрщик читает PNG с прозрачностью и без неё построчно, а несжатые BMP декодирует сразу в итоговое изображение. Для большого JPEG он может сразу выбрать размер под окно. При увеличении загружается оригинал. Уменьшенная копия может немного отличаться от прежней.

### Видео и субтитры

- Откройте MKV, WebM или MP4. Наведите указатель на шкалу, чтобы увидеть кадр и время. Тяните ползунок для перемотки. Для паузы щёлкните по видео один раз, для полного экрана — дважды или нажмите **F**. Клавиши **0–9** перематывают к 0–90% длительности. Есть покадровый просмотр и повтор участка A–B.
- Длинные MKV начинают воспроизводиться, пока плеер читает индекс. В это время над шкалой видно только время. Если нужная часть файла ещё не прочитана, плеер отложит переход до неё.
- Правый щелчок по видео открывает список озвучек и субтитров. **T** меняет звук, **J** переключает субтитры. Для сдвига на 100 мс нажмите `[` или `]`, для сброса — **K**. К файлу `film.mkv` можно положить `film.ru.srt`, `film.vtt`, `film.ass` или `film.ssa` в UTF-8.
- **Ускорение.** Плеер предпочитает Vulkan Video для H.264, HEVC, AV1 и VP9. В Windows при недоступности Vulkan для H.264 доступен D3D11, для HEVC и VP9 — NVDEC. AV1 в этом случае работает на CPU. [Результаты AV1 и VP9](VULKAN-AV1-VP9-RU.md). На совместимых NVIDIA режим **NVDEC · VRAM** переносит данные кадра между текстурами на видеокарте без промежуточного копирования в оперативную память. **NVDEC · RAM** использует буфер в ОЗУ. Для программного AV1 плеер сам подбирает число потоков и размер очереди.

На RTX 4090 проверены короткие ролики 8K UHD с HEVC Main 10, AV1 10 бит и VP9 8 бит. H.264 в 8K на процессоре отставал при 24 кадрах/с. Для 10-битного видео на Vulkan доступен вывод RGB10A2 в SDR с переходом на 8 бит при необходимости.

### Музыка и многоканальный звук

- В плеере можно слушать WAV, FLAC, MP3, Opus, AAC-LC, Vorbis, ALAC, WavPack и TTA. Поддержка зависит от контейнера. Для отдельных WAV, FLAC, целочисленных WavPack и TTA выше 16 бит предусмотрена передача 32-битных отсчётов в SDL. Для WAV с плавающей точкой доступен F32. При отказе устройства плеер пробует 16 бит.
- Для Dolby Digital и Dolby Digital Plus доступны стерео, 5.1 и 7.1. В совместимых E-AC-3 с Atmos JOC плеер распределяет аудиообъекты по колонкам и передаёт PCM. Для TrueHD доступен канальный микс, для AC-4 — моно и стерео. Оба формата пока экспериментальные.
- AAC-LC 5.1 и DTS Core сводятся в стерео. В DTS-HD используется встроенное ядро DTS, если оно есть. Высотных каналов, обработки объектов TrueHD Atmos, Dolby MAT и передачи закодированного звука по HDMI пока нет.

### Сравнение версий 7 и 8

Время в миллисекундах на Windows 11 с Core Ultra 7 265K и RTX 4090. Для сравнения взята промежуточная сборка 7.0.0.25.

| Задача | 7.0.0.25 | 8.0.0 |
|---|---:|---:|
| Открыть PNG без прозрачности | 53,39 | 24,24 |
| Открыть PNG с прозрачностью | 51,53 | 36,69 |
| Открыть BMP | 48,33 | 25,77 |
| Подготовить JPEG для окна 1920×1080 | 29,78 | 26,19 |
| Открыть JPEG в полном размере | 21,82 | 22,89 |
| Декодировать WAV 16 бит | 25,09 | 18,38 |
| Декодировать Opus | 227,84 | 164,70 |
| Перемотать H.264, 1080p | 52,70 | 30,05 |
| Перемотать HEVC Main 10, 4K | 81,60 | 44,58 |

Для фото 3840×2160 и 75 секунд стереозвука взята медиана пяти прогонов с запуском процесса. Перемотка через Vulkan измерялась до получения нужного кадра в трёх сериях по 12 переходов. Задержки монитора и акустики не учитывались. [Подробный отчёт и сравнение с FFmpeg](RELEASE-8-RU.md).

### Ограничения

Текущий выпуск рассчитан на локальные файлы и Windows x64. Для HEVC в MP4 и MKV нужен Vulkan Video H.265 либо NVIDIA NVDEC. [Замеры HEVC и 10-битный вывод](VULKAN-HEVC-RU.md). Выход HDR, Dolby Vision и графические субтитры PGS/VobSub пока недоступны. Поддержка многоканального звука, сложного монтажа и фрагментированных MP4 ограничена. Аппаратные режимы зависят от драйвера и профиля видео. Автообновления и автоматического переноса старых настроек нет.

[Управление](bundle/README-RU.txt) · [Подробные ограничения](STATUS-RU.md) · [Сборка](BUILD.txt) · [Сообщить об ошибке](https://github.com/Pupokman/WannedView/issues)

## English

The installer works per user and preserves your default apps. For portable use, extract the **entire ZIP** and run `WannedView7.exe`. The package includes its format helpers and playback libraries. The filename stays the same in 9.0 so existing shortcuts and file associations keep working.

### Fixes in 9.0.1

Some MP4 files stopped with an audio track error a few seconds into playback. Wanned View now handles rounding in AAC timestamps and keeps audio in sync across gaps. If a track fails, the player tries the next one. If none work, the video keeps playing without sound.

### New in 9.0

Playback continues while you resize the window. The player fits the window to the video and the available desktop space. Press **F12** to choose one of six themes or set the button and timeline colors yourself.

Press **Ctrl+O** in the player to open several episodes or drop them into the window. **Ctrl+S** saves the queue as M3U8. **PgUp** and **PgDn** switch files. Press **I** to bookmark a moment. Enable history in the viewer to resume playback where you stopped.

Right-click for the queue, bookmarks, track selection and eight-band equalizer. Press **X** to switch sound profiles. The player now reads AU and SND. Drop SRT, ASS or SSA subtitles onto a video, including Windows-1251 and UTF-16 files with a byte order mark.

### Photos and images

Pin a photo with **B** and open a second photo. Use **Shift+B** to drag a divider across both images. **Shift+D** shows the RGBA difference between images of matching dimensions.

Drop a folder, archive or file into the window. Press **G** for the gallery. **Ctrl+K** searches commands in English and Russian.

- **Photos.** Browse archives, mark favorites, run a slideshow, pick colors and print. Large images can open at a reduced size while the original loads on zoom. The adjacent-frame cache has a 32 MiB budget. Current images, thumbnails and undo history use additional memory.
- **Editing.** Crop, resize, rotate, adjust exposure, apply filters, undo edits and export in batches. Save a copy with **Ctrl+Shift+S**. Re-encoding may discard metadata.
- **Motion Photo.** Press **M** to play a supported clip or **Shift+M** to extract its MP4.

Version 8 reads RGB and RGBA PNGs one row at a time and decodes uncompressed BMPs straight into the output buffer. When you browse large JPEGs, it can decode a smaller image to fit the window. Zooming in loads the original. Scaled previews may look slightly different from earlier versions.

### Video and subtitles

- Open an MKV, WebM or MP4. Hover over the timeline for a frame preview and timestamp, or drag to seek. Click once to pause. Double-click or press **F** for fullscreen. Keys **0–9** jump to 0–90% of the running time. You can also step through frames or loop an A–B segment.
- Long MKVs can start playing while the player reads the index. Until it finishes, hovering shows the timestamp alone. If you seek ahead of the index, the player jumps to that spot when it has read that far.
- Right-click the video to select audio or subtitles. Press **T** to switch audio tracks and **J** to cycle subtitles. Use `[` or `]` to adjust timing in 100 ms steps and **K** to reset it. For external subtitles, place a UTF-8 file such as `film.en.srt`, `film.vtt`, `film.ass` or `film.ssa` next to `film.mkv`.
- **Acceleration.** This build prefers Vulkan Video for H.264, HEVC, AV1 and VP9. If Vulkan is unavailable, Windows can use D3D11 for H.264 and NVDEC for HEVC and VP9. AV1 falls back to CPU decoding. On supported NVIDIA GPUs, **NVDEC · VRAM** keeps frame transfers on the GPU. **NVDEC · RAM** uses a host buffer. Software AV1 adjusts worker count, frame parallelism and queue depth automatically.

Short 8K UHD samples were tested on an RTX 4090 using HEVC Main 10, 10-bit AV1 and 8-bit VP9. The 8K H.264 sample fell back to the CPU and could not keep up with 24 fps.

### Music and surround sound

- Listen to WAV, FLAC, MP3, Opus, AAC-LC, Vorbis, ALAC, WavPack and TTA, depending on the container. Standalone WAV, FLAC, integer WavPack and TTA files above 16 bits can use 32-bit PCM up to the SDL output queue. Floating-point WAV can use F32. If the device rejects the format, the player tries 16-bit output.
- Dolby Digital and Digital Plus support stereo, 5.1 and 7.1. For compatible E-AC-3 tracks with Atmos JOC, the player renders objects to your speaker layout and sends PCM to the device. Experimental TrueHD playback uses the channel mix. Experimental AC-4 playback supports mono and stereo.
- The player downmixes AAC-LC 5.1 and DTS Core to stereo. DTS-HD playback requires an embedded DTS core. Height channels, TrueHD Atmos objects, Dolby MAT and HDMI bitstream passthrough are unavailable.

### Versions 7 and 8 compared

Times in milliseconds on Windows 11 with a Core Ultra 7 265K and RTX 4090. The baseline was an intermediate build, 7.0.0.25.

| Task | 7.0.0.25 | 8.0.0 |
|---|---:|---:|
| Open a PNG without alpha | 53.39 | 24.24 |
| Open a PNG with alpha | 51.53 | 36.69 |
| Open a BMP | 48.33 | 25.77 |
| Fit a JPEG to 1920×1080 | 29.78 | 26.19 |
| Open a full-size JPEG | 21.82 | 22.89 |
| Decode 16-bit WAV | 25.09 | 18.38 |
| Decode Opus | 227.84 | 164.70 |
| Seek in 1080p H.264 | 52.70 | 30.05 |
| Seek in 4K HEVC Main 10 | 81.60 | 44.58 |

The image and audio figures are medians of five runs including startup, using 3840×2160 images and 75 seconds of stereo audio. Vulkan seek tests timed three sets of 12 seeks to the requested frame. These figures exclude display and speaker latency.

[Image and audio measurements](Benchmarks-8-media.csv) · [Video](Benchmarks-8-video.csv) · [Seeking](Benchmarks-8-seek.csv) · [Report a bug](https://github.com/Pupokman/WannedView/issues)

### Current limits

Windows x64 desktop and local files only. HEVC in MP4 and MKV uses Vulkan Video H.265 or NVIDIA NVDEC. The Vulkan path supports 10-bit SDR presentation for HEVC, VP9 and AV1, with an 8-bit fallback. HDR output, Dolby Vision, PGS and VobSub are unavailable. Some multichannel audio, fragmented MP4 files and complex edits may fail. Hardware support depends on the driver and stream profile. Updates and settings migration are manual.

## Исходники и лицензии · Source and credits

[Build instructions](BUILD.txt)

Для сборки из Git сначала выполните `python Build/restore.py`. Этот шаг восстанавливает зависимости из полного архива и проверяет контрольные суммы. В полном архиве зависимости уже есть.

For a Git checkout, run `python Build/restore.py` once to restore and verify pinned dependencies. The offline source archive already contains these files.

Приложение и плеер написаны на Rust. В проекте есть сторонние библиотеки, изменённые декодеры, переводы и порты отдельных алгоритмов FFmpeg. Плеер работает без исполняемых файлов и библиотек FFmpeg.

The Rust viewer and player use third-party components including SDL2, libass, ImageMagick, 7-Zip, modified decoders and localization material. Some conversion routines were ported from FFmpeg. Playback does not load FFmpeg libraries or run its CLI. Development tests use the CLI to generate fixtures and check output.

[GPL-3.0-only](LICENSE.txt) · [Credits](NOTICES.txt) · [Player notices](player/NOTICE.txt) · [Rust licenses](bundle/Rust-Licenses.txt) · [Media licenses](bundle/Media/licenses)
