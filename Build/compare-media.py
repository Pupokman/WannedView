"""Playback benchmarks. No logging of file contents; the FFmpeg CLI is used by tests only."""
import argparse, csv, os, re, statistics, subprocess as sp, time, sys, hashlib
from pathlib import Path
from importlib.util import spec_from_file_location,module_from_spec
def metrics():
 mod=spec_from_file_location("vbench",Path(__file__).with_name("compare-video.py"))
 v=module_from_spec(mod);mod.loader.exec_module(v)
 return v.windows_metrics
def run(command,env):
 start=time.perf_counter_ns()
 with sp.Popen(command,env=env,stdout=sp.PIPE,stderr=sp.STDOUT) as p:
  b=p.communicate()[0]
  elapsed=(time.perf_counter_ns()-start)/1e6
  cpu,peak=metrics_win(p) if os.name=='nt' else ('','')
 if p.returncode:raise RuntimeError(b[-900:])
 return elapsed,cpu,peak,b.decode(errors="replace")
def measure(file,kind,engine):
 env=os.environ.copy()
 for key in ['WV_GAIN','WV_AT','WV_WIDE','WV_PCM','WV_NV12','WV_RGBA']:env.pop(key,None)
 env['WV_INPUT']=str(file.resolve())
 isff=engine=='ffmpeg'
 before=engine=='before'
 audio=kind=='sound'
 if isff:
  command=['ffmpeg','-nostdin','-v','error','-xerror','-i',str(file)]
  if audio:command+=['-map','0:a:0','-c:a','pcm_s16le']
  else:command+=['-frames:v','1','-vf','format=rgba','-c:v','wrapped_avframe']
  command+=['-f','null','-']
 elif kind in ('open','fit'):
  exe=args.old_image if before else args.image
  command=[str(exe.resolve()),kind,str(file)]
 else:
  exe=args.old_player if before else args.player
  command=[str(exe.resolve()),'music::measure_pcm' if audio else 'native::tests::measure_seek','--exact','--ignored','--nocapture']
 elapsed,cpu,peak,b=run(command,env)
 if isff:return elapsed,cpu,peak,'',''
 if audio:
  m=re.search(r'samples=(\d+) channels=(\d+) rate=(\d+) ms=([\d.]+)',b)
  return elapsed,cpu,peak,float(m[4]),m[1]
 if kind=='seek':
  m=re.search(r'seeks=(\d+) median_ms=([\d.]+)',b)
  return elapsed,cpu,peak,float(m[2]),m[1]
 fields=b.splitlines()[-1].split()
 return elapsed,cpu,peak,float(fields[0]),'x'.join(fields[1:])
if __name__=='__main__':
 parser=argparse.ArgumentParser(description=__doc__)
 for key in ['image','player','old-image','old-player']:parser.add_argument('--'+key,type=Path)
 parser.add_argument('--csv',required=True)
 parser.add_argument('--rounds',type=int,default=5)
 parser.add_argument('--seek',action='store_true')
 parser.add_argument('files',type=Path,nargs='+')
 args=parser.parse_args()
 if os.name=='nt':metrics_win=metrics()
 with open(args.csv,'x',newline='') as f:
  out=csv.writer(f);out.writerow(['file','test','engine','run','wall_ms','cpu_ms','peak_mib','inside_ms','samples_size_or_seeks'])
  for file in args.files:
   for kind in (['seek'] if args.seek else (['open','fit'] if file.suffix.lower() in ['.png','.jpg','.jpeg','.bmp'] else ['sound'])):
    engines=['v8']
    if (args.old_image if kind in ['open','fit'] else args.old_player):engines+=['before']
    if kind in ['open','sound']: engines+=['ffmpeg']
    result={k:[] for k in engines}
    for i in range(args.rounds+1):
     for key in engines:
      row=measure(file,kind,key)
      if i:
       result[key].append(row);out.writerow([file.name,kind,key,i,*row]);f.flush()
     engines=engines[1:]+engines[:1]
    for k,r in result.items():print(file.name,kind,k,*[round(statistics.median(x),3) if x[0]!='' else '-' for x in list(zip(*r))[:4]],r[0][-1],flush=True)

