<p align="center"><img src="src/logo.png" width="100" alt="Wanned View"></p>
<h1 align="center">Wanned View 7.0</h1>
<p align="center">Просмотрщик изображений и медиаплеер для Windows x64<br>Image viewer and media player for Windows x64</p>

<p align="center">
<a href="https://github.com/Pupokman/WannedView/releases/download/v7.0.0/WannedView-7.0.0-Setup-x64.exe"><strong>Установщик · Installer</strong></a> &nbsp; · &nbsp;
<a href="https://github.com/Pupokman/WannedView/releases/download/v7.0.0/WannedView-7.0.0-Portable-x64.zip"><strong>Portable ZIP</strong></a> &nbsp; · &nbsp;
<a href="https://github.com/Pupokman/WannedView/releases/tag/v7.0.0">Все файлы · Release</a> &nbsp; · &nbsp;
<a href="#english">English</a>
</p>

## Русский

Перетащите папку, архив или файл в окно. Клавиша **G** откроет галерею. Чтобы сравнить две версии снимка, закрепите первую клавишей **B** и перейдите к следующей стрелкой. Для проверки мелких деталей включите общий масштаб. **Ctrl+K** находит команды по русским и английским словам.

Установщик ставит программу для текущего пользователя и сохраняет выбор приложений по умолчанию. Для запуска без установки распакуйте **весь ZIP** и откройте `WannedView7.exe`. Библиотеки и обработчики уже в комплекте. Системные пакеты кодеков устанавливать не нужно.

### Что умеет

- **Фото и графика.** Просмотр папок и архивов, избранное, слайд-шоу, пипетка и печать. Для больших фотографий сначала загружается уменьшенная копия, при увеличении подгружается оригинал. Кэш соседних кадров ограничен 32 МиБ. Открытый файл, миниатюры и история правок занимают память отдельно.
- **Обработка.** Кадрирование, поворот, изменение размера, экспозиция, фильтры, отмена правок и пакетный экспорт. Для сохранения копии нажмите **Ctrl+Shift+S**. При перекодировании могут потеряться метаданные.
- **Motion Photo.** Нажмите **M**, чтобы посмотреть движение, или **Shift+M**, чтобы извлечь встроенный MP4.
- **Видео и музыка.** Поддерживаются в том числе MKV, WebM и MP4, видео H.264, AV1 и VP9, звук Opus, AAC-LC, MP3, Vorbis и FLAC. Есть покадровый просмотр, повтор участка A–B и выбор дорожек. В плеере **T** меняет звук, **J** переключает субтитры. Можно положить рядом с фильмом файл `film.ru.srt` или `film.ass`.
- **Ускорение.** Для H.264 плеер сначала проверяет D3D11, затем Vulkan Video. На совместимых NVIDIA режим **NVDEC · VRAM** переносит данные кадра между текстурами на видеокарте без промежуточного копирования в оперативную память. **NVDEC · RAM** использует буфер в ОЗУ. Для программного AV1 плеер сам подбирает число потоков и размер очереди.

### Что стало лучше и где есть регрессии

В коротком тесте 4K пиковая память снизилась на **79 МиБ**. На более длинном ролике выигрыш составил **40 МиБ**. Декодер экономит память, обрабатывая по одному кадру, и может вернуть параллельную обработку при нехватке готовых кадров.

| AV1, 24 кадра/с | Пиковая память, МиБ | Время CPU, с | Худшее опоздание, мс |
|---|---:|---:|---:|
| 4K, 6 с | 237 → 158 | 6,16 → 5,92 | 4,17 → 0,23 |
| 4K, 18 с | 244 → 203 | 17,12 → 16,72 | 53,58 → 17,32 |
| 1440p, 6 с | 129 → 88 | 3,62 → 3,51 | 5,12 → 16,06 |

Автор проверил сборку 22 на своём компьютере с Windows. В таблице сравниваются Preview 21 и движок сборки 22, вошедший в 7.0.0. Численные замеры сделаны на Linux с программным декодированием и виртуальным выводом SDL. Таблица показывает медианы пикового RSS и процессорного времени, а также худшее опоздание за все прогоны. На реальном мониторе в Windows результаты могут отличаться.

В коротком тесте 4K первый кадр появлялся примерно за 60 мс в обеих версиях, но старт непрерывного воспроизведения замедлился с 217 до 352 мс. На одном MP4 расход CPU вырос на 0,75%. В пяти сценариях 25 из 2926 кадров вышли позже расчётного времени, один из них на 47,91 мс. [Методика и все прогоны](BENCHMARKS.md).

### Ограничения

Текущий выпуск рассчитан на локальные файлы и Windows x64. Для HEVC в MP4 и MKV нужен совместимый NVIDIA NVDEC. Выход HDR, Dolby Vision и графические субтитры PGS/VobSub пока недоступны. Поддержка многоканального звука, сложного монтажа и фрагментированных MP4 ограничена. Аппаратные режимы зависят от драйвера и профиля видео. Автообновления и автоматического переноса старых настроек нет.

[Управление](bundle/README-RU.txt) · [Подробные ограничения](STATUS-RU.md) · [Сборка](BUILD.txt) · [Сообщить об ошибке](https://github.com/Pupokman/WannedView/issues)

## English

Drop a folder, archive or file into the window. Press **G** for the gallery. Pin one photo with **B**, move to the next one and enable synchronized zoom to compare fine details. **Ctrl+K** searches commands in English and Russian.

The installer works per user and preserves your default apps. For portable use, extract the **entire ZIP** and run `WannedView7.exe`. The package includes its format helpers and playback libraries.

### Features

- **Photos.** Browse archives, mark favorites, run a slideshow, pick colors and print. Large images can open at a reduced size while the original loads on zoom. The adjacent-frame cache has a 32 MiB budget. Current images, thumbnails and undo history use additional memory.
- **Editing.** Crop, resize, rotate, adjust exposure, apply filters, undo edits and export in batches. Save a copy with **Ctrl+Shift+S**. Re-encoding may discard metadata.
- **Motion Photo.** Press **M** to play a supported clip or **Shift+M** to extract its MP4.
- **Playback.** Play supported MKV, WebM and MP4 files with H.264, AV1 and VP9 video. Audio formats include Opus, AAC-LC, MP3, Vorbis and FLAC. Step through frames, loop an A–B segment, switch audio with **T** and cycle subtitles with **J**. Sidecar files such as `film.ru.srt` and `film.ass` work alongside embedded text tracks.
- **Acceleration.** H.264 tries D3D11 and then Vulkan Video. On supported NVIDIA GPUs, **NVDEC · VRAM** keeps frame transfers on the GPU. **NVDEC · RAM** uses a host buffer. Software AV1 adjusts worker count, frame parallelism and queue depth automatically.

### Performance and trade-offs

Compared with Preview 21, build 22 reduced median peak RSS from **237 to 158 MiB** on a six-second 4K AV1 clip and from **244 to 203 MiB** on the repeated 18-second clip. CPU time fell by 3.9% and 2.4%. The first picture still appeared in about 60 ms on the short clip, but the playback clock started later, at 352 ms instead of 217 ms.

Worst timing at 1440p rose from 5.12 to 16.06 ms. One MP4 used 0.75% more CPU. Across five cases, 25 of 2,926 timed frames were late, including one by 47.91 ms. The author tested build 22 on a Windows PC. The figures here come from Linux software playback tests with dummy SDL output. They do not measure Windows GPU performance or display latency. [Results and methodology](BENCHMARKS.md).

### Current limits

Windows x64 desktop and local files only. HEVC in MP4 and MKV requires compatible NVIDIA NVDEC hardware. HDR output, Dolby Vision, PGS and VobSub are unavailable. Some multichannel audio, fragmented MP4 files and complex edits may fail. Hardware support depends on the driver and stream profile. Updates and settings migration are manual.

## Исходники и лицензии · Source and credits

[Полный архив для автономной сборки · Offline source archive](https://github.com/Pupokman/WannedView/releases/download/v7.0.0/WannedView-7.0.0-Source.zip) · [Build instructions](BUILD.txt)

Для сборки из Git сначала выполните `python Build/restore.py`. Этот шаг восстанавливает зависимости из полного архива и проверяет контрольные суммы. В полном архиве зависимости уже есть.

For a Git checkout, run `python Build/restore.py` once to restore and verify pinned dependencies. The offline source archive already contains these files.

Приложение и плеер написаны на Rust. В проекте есть сторонние библиотеки, изменённые декодеры, переводы и порты отдельных алгоритмов FFmpeg. Плеер работает без исполняемых файлов и библиотек FFmpeg.

The Rust viewer and player use third-party components including SDL2, libass, ImageMagick, 7-Zip, modified decoders and localization material. Some conversion routines were ported from FFmpeg. Playback does not load FFmpeg libraries or run its CLI. Development tests use the CLI to generate fixtures and check output.

[GPL-3.0-only](LICENSE.txt) · [Credits](NOTICES.txt) · [Player notices](player/NOTICE.txt) · [Rust licenses](bundle/Rust-Licenses.txt) · [Media licenses](bundle/Media/licenses)
