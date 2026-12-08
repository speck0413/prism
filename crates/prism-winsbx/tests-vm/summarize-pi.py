import json,sys
raw=open(sys.argv[1],'rb').read()
txt=raw.decode('utf-16') if raw[:2] in (b'\xff\xfe',b'\xfe\xff') else raw.decode('utf-8-sig','replace')
for l in txt.splitlines():
    try: e=json.loads(l)
    except: continue
    t=e.get('type')
    if t=='tool_execution_start':
        print('TOOL', e.get('toolName'), json.dumps(e.get('args'))[:300])
    elif t=='tool_execution_end':
        print('  ->', 'ERR' if e.get('isError') else 'ok', json.dumps(e.get('result'))[:500])
    elif t=='message_end' and e.get('message',{}).get('role')=='assistant':
        for c in e['message'].get('content',[]):
            if c.get('type')=='text': print('TEXT', c['text'][:500])
        if e['message'].get('errorMessage'): print('ERRMSG', e['message']['errorMessage'])
