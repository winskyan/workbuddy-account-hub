#!/usr/bin/env python3
# -*- coding: utf-8 -*-
"""
一次性数据修复：三账号定时任务「每账号一份、内容一致、切到谁启用谁」。
背景与授权见 reviews/changes/20261219-hub-task-parity-fix.md。

原则：
- 只改 automations / sessions.session_settings / hub_copy_map / automation_runtime_state，
  绝不改 auth.info / local_storage 登录态 / spaces 归属。
- 每个快照库按 name 归并到 1 条 keeper，内容统一取 f0b13e51 的完整版（三库指纹已确认一致）。
- keeper 的 owner_user_id / space_id 改成本账号 uid / 本账号唯一活跃 AI-Team 工程。
- 当前账号 f0b13e51 全 ACTIVE 并补 next_run_at；其余账号快照全 PAUSED + next_run_at=NULL
  （切到该账号时由 Hub 的 activate_account_automations 自动启用）。
- 多余副本软删并把引用归并到 keeper。
- 会话里指向已软删 automation id 的 session_settings 改写为 keeper id；space 为空的归本账号工程。

用法：
  python3 fix_task_parity_20261219.py --dry-run   # 只打印计划，不写库
  python3 fix_task_parity_20261219.py --apply     # 实际执行
"""
import argparse, sqlite3, os, sys, json, hashlib
from datetime import datetime, timedelta, timezone

VAULT = os.path.expanduser('~/.workbuddy-account-hub/vault')
LIVE = os.path.expanduser('~/.workbuddy/workbuddy.db')
CUR = 'f0b13e51-afad-4273-8cdf-5f4cfe2362c2'  # 当前启用账号
ACCOUNTS = {
    '3d354b9c-dcba-4745-a2a7-ddedf9c2b369': 'win133',
    'd060d911-294a-412f-93af-75b38ca57993': 'd060d911',
    'f0b13e51-afad-4273-8cdf-5f4cfe2362c2': 'f0b13e51',
}
# 本账号唯一活跃 AI-Team 工程（deleted_at=-1，primary_folder_path=E:\AI-Team）
ACTIVE_SPACE = {
    '3d354b9c-dcba-4745-a2a7-ddedf9c2b369': '7d972e3c-0000-0000-0000-000000000000',
    'd060d911-294a-412f-93af-75b38ca57993': '234f5d49-0000-0000-0000-000000000000',
    'f0b13e51-afad-4273-8cdf-5f4cfe2362c2': '234f5d49-0000-0000-0000-000000000000',
}

# 内容列：从 keeper 模板复制，保证三账号内容一致（排除身份/状态/时间/归属/引用列）
IDENTITY_COLS = {'id','name','status','owner_user_id','owner_status','owner_source',
                 'space_id','next_run_at','last_run_at','created_at','updated_at','deleted_at'}
WEEKDAY = {'MO':0,'TU':1,'WE':2,'TH':3,'FR':4,'SA':5,'SU':6}

def now_ms():
    return int(datetime.now(timezone.utc).timestamp()*1000)

def next_run_from_rrule(rrule, now_ms_val):
    """复刻 Rust tasks.rs::next_run_from_rrule（本地时区 = Asia/Shanghai）。"""
    local_tz = timezone(timedelta(hours=8))
    ex=set(); base=''
    for line in (rrule or '').splitlines():
        l=line.strip()
        if not l: continue
        if l[:7].upper()=='EXDATE:':
            for tok in l[7:].split(','):
                tok=tok.strip()
                try:
                    dt=datetime.strptime(tok,'%Y%m%dT%H%M%SZ').replace(tzinfo=timezone.utc)
                    ex.add(int(dt.timestamp()))
                except ValueError: pass
        elif not base:
            base=l
    if not base: return None
    freq=''; interval=1; byday=[]; byhour=[]; byminute=[]
    for part in base.split(';'):
        if '=' not in part: continue
        k,v=part.split('=',1); k=k.strip().upper(); v=v.strip()
        if k=='FREQ': freq=v.upper()
        elif k=='INTERVAL':
            try: interval=max(1,int(v))
            except ValueError: interval=1
        elif k=='BYDAY': byday=[WEEKDAY[x.strip().upper()] for x in v.split(',') if x.strip().upper() in WEEKDAY]
        elif k=='BYHOUR': byhour=[int(x) for x in v.split(',') if x.strip().isdigit() and int(x)<24]
        elif k=='BYMINUTE': byminute=[int(x) for x in v.split(',') if x.strip().isdigit() and int(x)<60]
    if not byminute: byminute=[0]
    byminute=sorted(set(byminute))
    now_local=datetime.fromtimestamp(now_ms_val/1000, local_tz)
    if not byhour: byhour=[now_local.hour]
    byhour=sorted(set(byhour))
    def accept(ndt):
        ms=int(ndt.replace(tzinfo=local_tz).timestamp()*1000)
        if ms<=now_ms_val: return None
        if int(ndt.replace(tzinfo=local_tz).timestamp()) in ex: return None
        return ms
    if freq=='HOURLY':
        cur=now_local.replace(second=0,microsecond=0)+timedelta(minutes=1)
        limit=cur+timedelta(days=8)
        while cur<=limit:
            if cur.minute in byminute:
                hour_ok = interval<=1 or (int(cur.timestamp())//3600)%interval==0
                if hour_ok:
                    r=accept(cur.replace(tzinfo=None))
                    if r is not None: return r
            cur+=timedelta(minutes=1)
        return None
    if freq in ('DAILY','WEEKLY'):
        today=now_local.date()
        for d in range(0,401):
            date=today+timedelta(days=d)
            if freq=='WEEKLY' and byday and date.weekday() not in byday: continue
            for h in byhour:
                for m in byminute:
                    ndt=datetime(date.year,date.month,date.day,h,m,0)
                    r=accept(ndt)
                    if r is not None: return r
        return None
    return None

def cols_of(c):
    return [r[1] for r in c.execute('pragma table_info(automations)')]

def table_exists(c, name):
    return c.execute("select count(*) from sqlite_master where type='table' and name=?",(name,)).fetchone()[0]>0

def load_template():
    """取 f0b13e51 快照库每个 name 内容最全的一条作为模板。"""
    db=os.path.join(VAULT,CUR,'snapshot','workbuddy.db')
    con=sqlite3.connect(f'file:{db}?mode=ro',uri=True); c=con.cursor()
    cols=cols_of(c); content=[x for x in cols if x not in IDENTITY_COLS]
    idx={x:i for i,x in enumerate(cols)}
    tpl={}
    names=[r[0] for r in c.execute("select distinct name from automations where deleted_at is null").fetchall()]
    c2=con.cursor()
    for nm in names:
        rows=c2.execute("select * from automations where deleted_at is null and name=?",(nm,)).fetchall()
        # 内容最长者
        best=max(rows,key=lambda r: sum(len(str(r[idx[x]] or '')) for x in content))
        tpl[nm]={x:best[idx[x]] for x in content}
    con.close()
    return tpl,cols

def detect_space(c,uid):
    """探测该账号活跃 AI-Team 工程的真实 id（E:/AI-Team, deleted_at in (null,-1,0)）。"""
    cols=[r[1] for r in c.execute('pragma table_info(spaces)')]
    usercol='user_id' if 'user_id' in cols else 'owner_user_id'
    rows=list(c.execute(f"select id,name,primary_folder_path,deleted_at from spaces where {usercol}=?",(uid,)))
    cand=[r for r in rows if (r[3] is None or r[3] in (-1,0)) and r[2] and str(r[2]).replace('/','\\').lower().rstrip('\\')=='e:\\ai-team']
    if not cand:
        cand=[r for r in rows if (r[3] is None or r[3] in (-1,0)) and r[1]=='AI-Team']
    return cand[0][0] if cand else None

def fix_db(path, uid, label, tpl, cols, apply=True, is_live=False):
    con=sqlite3.connect(path); con.row_factory=sqlite3.Row; c=con.cursor()
    c.execute('pragma busy_timeout=10000')
    space=detect_space(c,uid)
    print(f"\n[{label}] uid={uid[:8]} space={space} is_live={is_live}")
    if not space:
        print('  !! 未找到活跃工程，跳过该库'); con.close(); return
    content=[x for x in cols if x not in IDENTITY_COLS]
    rows=list(c.execute("select * from automations where deleted_at is null"))
    groups={}
    for r in rows: groups.setdefault(r['name'],[]).append(r)
    n_keep=0; n_soft=0; n_space=0; n_owner=0
    ms=now_ms()
    for nm, grp in groups.items():
        # keeper 选择：有本账号工程 > ACTIVE > 最近更新 > 最早创建
        def key(r):
            sp_ok = 1 if (r['space_id']==space) else 0
            act = 1 if str(r['status']).upper()=='ACTIVE' else 0
            return (sp_ok, act, r['updated_at'] or 0, -(r['created_at'] or 0))
        grp.sort(key=key, reverse=True)
        keeper=grp[0]; dups=grp[1:]
        tgt_status='ACTIVE' if (is_live and uid==CUR) else ('ACTIVE' if uid==CUR else 'PAUSED')
        # 内容统一取模板，排期按 rrule 重算（当前账号）；其他账号清空
        sets={x:tpl[nm][x] for x in content if x in tpl[nm]}
        sets['owner_user_id']=uid
        sets['space_id']=space
        sets['status']=tgt_status
        sets['updated_at']=ms
        if tgt_status=='ACTIVE':
            rr=tpl[nm].get('rrule') or keeper['rrule']
            sets['next_run_at']=next_run_from_rrule(rr,ms) or (ms+300000)
        else:
            sets['next_run_at']=None
        if keeper['space_id']!=space: n_space+=1
        if keeper['owner_user_id']!=uid: n_owner+=1
        if apply:
            ass=' , '.join(f'{k}=?' for k in sets)
            c.execute(f"update automations set {ass} where id=?", list(sets.values())+[keeper['id']])
            for d in dups:
                did=d['id']
                if table_exists(c,'sessions'):
                    c.execute("update sessions set session_settings=replace(session_settings,?,?) where user_id=? and session_settings is not null and instr(session_settings,?)>0",
                              (did,keeper['id'],uid,did))
                if table_exists(c,'hub_copy_map'):
                    c.execute("update hub_copy_map set copy_id=? where kind='automation' and copy_id=?",(keeper['id'],did))
                if table_exists(c,'automation_runtime_state'):
                    c.execute("delete from automation_runtime_state where automation_id=?",(did,))
                c.execute("update automations set deleted_at=? where id=? and deleted_at is null",(ms,did))
        n_keep+=1; n_soft+=len(dups)
    # 会话 space 为空的归本账号工程
    n_sess=0
    if table_exists(c,'sessions'):
        n_sess=c.execute("select count(*) from sessions where user_id=? and deleted_at is null and (space_id is null or space_id='')",(uid,)).fetchone()[0]
        if apply and n_sess:
            c.execute("update sessions set space_id=? where user_id=? and deleted_at is null and (space_id is null or space_id='')",(space,uid))
    print(f'  keep={n_keep} softdelete={n_soft} space_fixed={n_space} owner_fixed={n_owner} sessions_space_fixed={n_sess}')
    if apply:
        con.commit()
        integ=c.execute('pragma integrity_check').fetchone()[0]
        print('  committed, integrity=',integ)
    con.close()

def main():
    ap=argparse.ArgumentParser()
    ap.add_argument('--apply',action='store_true')
    ap.add_argument('--dry-run',action='store_true')
    a=ap.parse_args()
    if not (a.apply or a.dry_run):
        print('specify --dry-run or --apply'); sys.exit(1)
    tpl,cols=load_template()
    print('template names:',len(tpl),'content cols:',len([x for x in cols if x not in IDENTITY_COLS]))
    apply=a.apply
    # 三个快照库
    for uid,label in ACCOUNTS.items():
        db=os.path.join(VAULT,uid,'snapshot','workbuddy.db')
        if os.path.isfile(db): fix_db(db,uid,label,tpl,cols,apply)
    # live 库：owner 归属不动，只按 f0b13e51 归并/激活
    if os.path.isfile(LIVE):
        fix_db(LIVE,CUR,'LIVE',tpl,cols,apply,is_live=True)

if __name__=='__main__':
    main()
