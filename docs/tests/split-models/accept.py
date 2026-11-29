import sys,os,subprocess,json,tempfile
P=sys.argv[1]; sys.path.insert(0,P); R=[]
def t(n,f):
    try: ok=bool(f())
    except Exception as e: ok=False; n+=" ("+type(e).__name__+")"
    R.append((ok,n))
d=tempfile.mkdtemp(); E=[{"date":"2026-01-05","amount":10.0,"category":"food","note":"a"},{"date":"2026-01-20","amount":2.5,"category":"bus","note":""},{"date":"2026-02-01","amount":4.25,"category":"food","note":""}]
def st():
    import store; return store
def rp():
    import report; return report
def va():
    import validate; return validate
t("store: missing file is empty",lambda: st().load(d+"/none.json")==[])
t("store: round trip",lambda: (st().save(d+"/x.json",E),st().load(d+"/x.json")==E)[1])
t("store: file is JSON",lambda: json.load(open(d+"/x.json"))==E)
t("report: total",lambda: abs(rp().total(E)-16.75)<1e-9 and rp().total([])==0)
t("report: by_category",lambda: rp().by_category(E)=={"food":14.25,"bus":2.5})
t("report: by_month",lambda: rp().by_month(E)=={"2026-01":12.5,"2026-02":4.25})
ok=lambda **k: va().check({**E[0],**k})
t("validate: valid",lambda: ok()==[])
t("validate: not a real date",lambda: ok(date="2026-02-30"))
t("validate: date form",lambda: ok(date="05/01/2026") and ok(date="2026-1-5"))
t("validate: amount",lambda: ok(amount=0) and ok(amount=-1) and ok(amount="x"))
t("validate: category",lambda: ok(category="") and ok(category="   "))
def cli(*a):
    return subprocess.run([sys.executable,"cli.py","--file",d+"/c.json",*a],cwd=P,capture_output=True,text=True,timeout=10)
t("cli: add",lambda: cli("add","2026-01-05","10","food","lunch").returncode==0 and len(json.load(open(d+"/c.json")))==1)
t("cli: add without note",lambda: cli("add","2026-01-06","2.5","bus").returncode==0)
t("cli: bad add refused",lambda: (lambda r: r.returncode==1 and r.stderr.strip() and len(json.load(open(d+"/c.json")))==2)(cli("add","2026-02-30","1","food")))
t("cli: bad amount refused",lambda: (lambda r: r.returncode==1 and "Traceback" not in r.stderr and len(json.load(open(d+"/c.json")))==2)(cli("add","2026-02-03","abc","food")))
t("cli: total",lambda: cli("total").stdout.strip()=="12.50")
t("cli: report",lambda: cli("report").stdout.split("\n")[:2]==["bus 2.50","food 10.00"])
t("readme mentions add and report",lambda: (lambda s:"add" in s and "report" in s and len(s)>80)(open(P+"/README.md").read()))
for ok_,n in R: print("PASS" if ok_ else "FAIL",n)
print(f"{sum(o for o,_ in R)}/{len(R)}")
