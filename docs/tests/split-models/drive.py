import socket,json,sys,time,subprocess
model,limit=sys.argv[1],float(sys.argv[2]); plan=json.load(open("/box/plan.json"))
subprocess.run(["pigeon","daemon","start"],capture_output=True)
for _ in range(50):
    try: s=socket.socket(socket.AF_UNIX); s.connect("/box/run/pigeon/pigeond.sock"); break
    except OSError: time.sleep(.2)
f=s.makefile("rw"); n=0
def call(m,p):
    global n; n+=1; f.write(json.dumps({"jsonrpc":"2.0","id":n,"method":m,"params":p})+"\n"); f.flush()
    while True:
        r=json.loads(f.readline())
        if r.get("id")==n: return r
root=call("tickets.approve",{"draft_id":plan["id"],"revision":plan["revision"],"draft":plan,"project":"/box/proj"})["result"]["id"]
t0=time.time(); asked=[]; started=set()
while time.time()-t0<limit:
    tree=call("tickets.get",{"id":root})["result"]; steps=[t for t in tree if t["kind"]=="step"]
    for t in steps:
        if t["lane"]=="ready" and t["id"] not in started:
            m="dashscope:qwen-plus" if t is steps[-1] else model
            r=call("tickets.start",{"id":t["id"],"mode":"accept-edits","model":m})
            if "result" in r: started.add(t["id"])
            elif "already" not in str(r): print("not started:",r.get("error",{}).get("message"))
    for a in call("approvals.list",{})["result"]:
        asked.append((a["agent_title"],a["request"]["tool"],a["request"]["subject"][:150]))
        call("approvals.answer",{"approval_id":a["id"],"answer":"allow_once"})
    for q in call("questions.list",{})["result"]:
        asked.append((q["agent_title"],"QUESTION",q["question"]["question"][:150])); call("questions.answer",{"question_id":q["id"],"reply":"dismissed"})
    tree=call("tickets.get",{"id":root})["result"]; steps=[t for t in tree if t["kind"]=="step"]
    if not any(t["status"] in("starting","running") for t in steps) and not any(t["lane"]=="ready" and t["id"] not in started for t in steps): break
    time.sleep(1)
tree=call("tickets.get",{"id":root})["result"]
for t in tree:
    if t["kind"]!="step": continue
    subs=[x for x in tree if x["parent"]==t["id"]]
    r=t["runs"][-1] if t["runs"] else None
    print(f'#{t["number"]} {t["title"][:44]:44} {t["status"]:10} {sum(x["status"]=="done" for x in subs)}/{len(subs)}', (r or {}).get("started","")[11:19],((r or {}).get("ended") or "")[11:19],"|",t["note"][:130].replace("\n"," "))
print("seconds",round(time.time()-t0)); assert any(r["session_id"] for t in tree for r in t["runs"]),"NO SESSION RAN: INVALID"
print("approvals",len(asked)); [print("  ",a) for a in asked[:25]]
subprocess.run(["pigeon","daemon","stop"],capture_output=True)
