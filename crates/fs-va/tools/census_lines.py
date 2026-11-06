import sys, collections
rows=[l.rstrip('\n').split('\t') for l in open(sys.argv[1])]
c=collections.Counter(); ex={}
for p,st,k,loc in rows:
    if st!='declined' or ':' not in loc: continue
    f,ln=loc.rsplit(':',1)
    try: t=open(f,errors='replace').read().split('\n')[int(ln)-1].strip()
    except Exception as e: t='?'+str(e)
    w=k+' | '+(t.split()[0] if t.split() else '')[:20]
    c[w]+=1; ex.setdefault(w,t[:110])
for w,n in c.most_common(30): print(n,w,'::',ex[w])
