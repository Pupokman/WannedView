"""Compare Vulkan Video decoding with NV12/P010 download or --device-frames
for device-local output. --cpu-web selects the older software test for VP9/AV1.
Run a release test binary directly. Wall time includes process startup and exit.
"""
import os, sys, subprocess, re, time, csv, statistics, argparse
from pathlib import Path

def windows_metrics(p):
    import ctypes as c
    from ctypes import wintypes as w
    class Memory(c.Structure):
        _fields_=[("size",w.DWORD),("faults",w.DWORD),("peak",c.c_size_t),("rest",c.c_size_t*7)]
    mem=Memory()
    mem.size=c.sizeof(mem)
    h=w.HANDLE(int(p._handle))
    times=[c.c_uint64() for _ in range(4)]
    if not c.windll.kernel32.GetProcessTimes(h,*(c.byref(t) for t in times)):
        raise c.WinError()
    if not c.windll.psapi.GetProcessMemoryInfo(h,c.byref(mem),mem.size):
        raise c.WinError()
    return round((times[2].value+times[3].value)/10000,2),round(mem.peak/1048576,2)

def run(label,exe,clip,codec,hardware,fmt,resident=False):
    env=os.environ.copy()
    for name in ['WV_NV12','WV_VERIFY','WV_DUMP','WV_DEVICE_FRAMES']:
        env.pop(name,None)
    env['WV_INPUT']=str(clip.resolve())
    if resident and label=='wv':
        env['WV_DEVICE_FRAMES']='1'
    if label=='ffmpeg':
        args=['ffmpeg','-hide_banner','-v','error','-xerror','-nostdin','-progress','pipe:1','-nostats']
        if hardware:
            args += ['-hwaccel','vulkan','-hwaccel_output_format','vulkan']
        args += ['-i',str(clip),'-map','0:v:0','-an','-sn','-dn']
        if hardware and not resident:
            args += ['-vf','hwdownload,format='+('p010le' if fmt=='yuv420p10le' else 'nv12')]
        args += ['-fps_mode','passthrough','-f','null','-']
    else:
        args=[str(exe.resolve()),'native::tests::'+('vulkan_throughput' if codec=='h264' else ('vulkan_web' if hardware else 'web_check')),'--ignored','--exact','--nocapture']
    start=time.perf_counter()
    with subprocess.Popen(args,env=env,stdout=subprocess.PIPE,stderr=subprocess.STDOUT) as p:
        try:
            output=p.communicate(timeout=180)[0].decode(errors='replace')
        except subprocess.TimeoutExpired:
            p.kill()
            p.wait()
            raise
        ms=(time.perf_counter()-start)*1000
        cpu,peak=windows_metrics(p) if os.name=='nt' else ('','')
    matches=re.findall(r'(?m)^frames?=\s*(\d+)',output)
    if p.returncode or not matches:
        raise RuntimeError(output[-2000:])
    frames=int(matches[-1])
    stats = frames, round(ms,2), round(1000*frames/ms,2),cpu,peak
    if not resident:
        return stats
    steady=''
    if label=='wv':
        m=re.search(r'resident=true steady_frames=(\d+) steady_fps=([\d.]+)',output)
        if not m:raise RuntimeError('Missing device-local frame confirmation')
        steady=float(m[2])
    return (*stats,steady)

def main():
    parser=argparse.ArgumentParser(description=__doc__)
    parser.add_argument('test',type=Path,help='cargo test --lib --release --no-run executable')
    parser.add_argument('clips',type=Path,nargs='+')
    parser.add_argument('--before',type=Path)
    parser.add_argument('--cpu-web',action='store_true')
    parser.add_argument('--rounds',type=int,default=5)
    parser.add_argument('--csv',default='vulkan.csv')
    parser.add_argument('--device-frames',action='store_true',
        help='AVC, HEVC, AV1 and VP9. Keep frames on the GPU in both engines. No --before or --cpu-web.')
    opts=parser.parse_args()
    if opts.device_frames and (opts.before or opts.cpu_web):
        parser.error('Use a separate host-output run for legacy builds and CPU decoders.')
    engines=[('wv',opts.test),('ffmpeg',None)]
    if opts.before:
        engines.append(('before',opts.before))
    with open(opts.csv,'x',newline='') as f:
        out=csv.writer(f)
        out.writerow(['file','codec','run','engine','frames','wall_ms','fps','cpu_ms','peak_working_set_MiB']+(['wv_steady_fps'] if opts.device_frames else []))
        for clip in opts.clips:
            codec=subprocess.check_output(['ffprobe','-v','error','-select_streams','v:0','-show_entries','stream=codec_name','-of','csv=p=0',str(clip)],text=True).strip()
            if codec not in ('h264','vp9','av1','hevc'):raise ValueError(codec)
            hardware=codec in ('h264','hevc') or not opts.cpu_web
            fmt=None
            if hardware:
                fmt=subprocess.check_output(['ffprobe','-v','error','-select_streams','v:0','-show_entries','stream=pix_fmt','-of','csv=p=0',str(clip)],text=True).strip()
                if fmt not in ('yuv420p','yuv420p10le'):raise ValueError('Expected 8/10-bit 4:2:0 input')
            results={name:[] for name,_ in engines}
            count=None
            for i in range(opts.rounds+1):
                for name,exe in engines:
                    numbers=run(name,exe,clip,codec,hardware,fmt,opts.device_frames)
                    if count is None:count=numbers[0]
                    if count!=numbers[0]:raise ValueError((clip,name,numbers,count))
                    if i:
                        results[name].append(numbers)
                        out.writerow([clip.name,codec,i,name,*numbers])
                        f.flush()
                engines=engines[1:]+engines[:1]
            for name,rows in results.items():
                print(clip.name,name,*[statistics.median(col) if col[0]!='' else '-' for col in zip(*rows)],flush=True)
if __name__=='__main__':
    main()
