# Wanned View 7.0 · AV1

[Все 24 прогона · All 24 runs](benchmarks.csv) · [Метрики · Metric definitions](BUILD.txt)

Сравнение Preview 21 и движка сборки 22 в релизе 7.0.0. В таблице указаны медианы процессорного времени и пикового RSS, максимальное опоздание и число опоздавших кадров в сборке 22. Для двух вертикальных роликов исходный замер памяти упирался в одинаковую нижнюю границу. Эти значения исключены. Пустые ячейки в CSV означают отсутствие пригодного замера.

Preview 21 → build 22. CPU seconds and peak resident memory are medians. Delay is the worst observed offset after SDL presentation. The final column counts all positive offsets in build 22. The two portrait clips hit the same measurement floor for RSS, so those values are omitted. Blank CSV fields indicate unavailable measurements.

| AV1, 24 fps | Runs per build | CPU (s) | RSS (MiB) | Max delay (ms) | Late / timed |
|---|---:|---:|---:|---:|---:|
| 3840×2160 · 6 s | 4 | 6.158 → 5.916 | 237.2 → 158.1 | 4.17 → 0.23 | 3 / 572 |
| 3840×2160 · 18 s | 2 | 17.123 → 16.718 | 243.5 → 203.3 | 53.58 → 17.32 | 7 / 862 |
| 2560×1440 · 6 s | 2 | 3.620 → 3.505 | 128.6 → 88.1 | 5.12 → 16.06 | 7 / 286 |
| 768×1376 · WebM | 2 | 6.887 → 6.337 | — | 18.03 → 47.91 | 7 / 484 |
| 1088×1600 · MP4 | 2 | 13.954 → 14.058 | — | 4.51 → 2.39 | 1 / 722 |

## Условия

Linux x86-64, AMD EPYC 9V74. Программное декодирование AV1, виртуальный вывод звука и видео SDL. Разрешение 4K относится к входному потоку. Окно вывода 960×540. Длинный тест повторяет один шестисекундный фрагмент трижды. В двух прогонах сборки 22 пик памяти на нём составил 158,7 и 247,9 МиБ. По этим коротким тестам нельзя судить о целом фильме или о скорости NVDEC на Windows.

Отсчёт опозданий начинается после первого кадра. Из 2926 кадров один опоздал больше чем на 1/30 с. Программа измеряла время возврата SDL_RenderPresent, физический вывод на монитор не измерялся. В этих тестах нет прямого сравнения с другими плеерами.

## Method

Linux x86-64, AMD EPYC 9V74, software AV1, dummy SDL video and audio, 960×540 output viewport. 4K describes the input. The 18 s test repeats a six-second segment three times. Build 22 peaked at 158.7 and 247.9 MiB in the two longer runs. The sample is too small to predict full-length movie playback or Windows GPU performance.

Timing excludes the first picture. One of 2,926 timed frames exceeded 1/30 s of delay. SDL_RenderPresent return times do not measure physical scanout. These runs compare two builds of Wanned View only.
