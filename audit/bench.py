"""Linux. Each sample starts a new process. Discard the first round."""
import os, sys, subprocess, statistics, tempfile
exe = sys.argv[1]
with tempfile.TemporaryDirectory() as d:
    for ext in ('png', 'jpg'):
        path = d + '/fixture.' + ext
        subprocess.run([exe, 'generate', path], check=True)
        runs = {m: [] for m in ('full', 'open', 'fit','warm', 'thumb', 'cached')}
        for n in range(8):
            for mode in runs:
                with tempfile.TemporaryFile() as f:
                    pid = os.posix_spawn(exe, [exe,mode,path], os.environ,
                        file_actions=[(os.POSIX_SPAWN_DUP2,f.fileno(),1)])
                    _, status, r = os.wait4(pid, 0)
                    assert status == 0
                    f.seek(0)
                    ms, w, h = f.read().split()
                    if n:
                        runs[mode].append((float(ms),r.ru_maxrss/1024,int(w),int(h)))
        for mode, values in runs.items():
            print(ext, mode, *(round(statistics.median(col),2) for col in zip(*values)),flush=True)
