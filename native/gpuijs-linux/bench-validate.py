#!/usr/bin/env python3
import json, os, socket, sys, time

sock_path = sys.argv[1] if len(sys.argv) > 1 else '/tmp/gpuijs-bench.sock'

class Bench:
    def __init__(self, path):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(path)
        self.file = self.sock.makefile('r')
        self.next_id = 1
    def cmd(self, payload, timeout=8):
        ident = self.next_id
        self.next_id += 1
        payload = {'id': ident, **payload}
        self.sock.sendall((json.dumps(payload) + '\n').encode())
        deadline = time.time() + timeout
        while time.time() < deadline:
            line = self.file.readline()
            if not line:
                raise RuntimeError('bench socket closed')
            reply = json.loads(line)
            if reply.get('id') == ident:
                return reply
        raise TimeoutError(f'timeout waiting for bench reply {ident}')
    def query(self, selector, index=0):
        return self.cmd({'cmd':'query','selector':selector,'index':index}).get('rect')
    def input(self, input):
        return self.cmd({'cmd':'input','input':input}, timeout=12)
    def click_rect(self, rect):
        return self.input({'kind':'click','x':rect['x']+rect['width']/2,'y':rect['y']+rect['height']/2})
    def key(self, text, **mods):
        modifiers = {k: bool(v) for k,v in mods.items()}
        return self.input({'kind':'key','text':text,'modifiers':modifiers})

def wait_query(bench, selector, timeout=12, index=0):
    deadline=time.time()+timeout
    while time.time()<deadline:
        try:
            r=bench.query(selector,index)
            if r: return r
        except Exception:
            pass
        time.sleep(.2)
    raise RuntimeError(f'timed out waiting for {selector}')

def wait_gone(bench, selector, timeout=8):
    deadline=time.time()+timeout
    while time.time()<deadline:
        if not bench.query(selector): return True
        time.sleep(.2)
    return False

results={}
bench=Bench(sock_path)

diff=wait_query(bench,'.diff-container',timeout=18)
text_target=None
for _ in range(40):
    text_target=bench.query('.cm-keyword') or bench.query('.cm-def') or bench.query('.cm-variable')
    if text_target: break
    time.sleep(.25)
results['complexDiff']={
    'rendered': True,
    'syntaxToken': bool(text_target),
    'height': diff.get('height'),
    'scrollHeight': diff.get('scrollHeight'),
}
# Pick whichever common diff container actually scrolls, after the virtualized rows load.
scroll_selector=None
scroll_rect=None
for _ in range(40):
    for selector in ['.ReactVirtualized__List','.ReactVirtualized__Grid','.diff-container','.side-by-side-diff-container','#diff','.panel']:
        r=bench.query(selector)
        if r and r.get('scrollHeight',0) > r.get('height',0) + 20 and r.get('width',0) > 500:
            scroll_selector=selector; scroll_rect=r; break
    if scroll_rect: break
    time.sleep(.25)
if scroll_rect:
    before=scroll_rect.get('scrollTop',0)
    bench.input({'kind':'wheel','x':scroll_rect['x']+scroll_rect['width']/2,'y':scroll_rect['y']+scroll_rect['height']/2,'dy':500})
    time.sleep(.4)
    after=bench.query(scroll_selector) or {}
    results['complexDiffScroll']={'selector':scroll_selector,'before':before,'after':after.get('scrollTop'),'pass':after.get('scrollTop',0)>before}
else:
    results['complexDiffScroll']={'pass':False,'reason':'no scrollable diff container found','candidates':{s:bench.query(s) for s in ['.ReactVirtualized__List','.ReactVirtualized__Grid','.diff-container','.side-by-side-diff-container','#diff','.panel']}}

# Dialog opening, initial focus containment, and Escape dismissal.
bench.key('n',control=True,shift=True)
time.sleep(.8)
dialog=wait_query(bench,'#create-branch',timeout=8)
results['dialogFocus']={'opened':True,'containsActive':dialog.get('containsActive'),'active':dialog.get('active')}
bench.key('Escape')
time.sleep(.8)
results['dialogEscape']=wait_gone(bench,'#create-branch',timeout=5)

# Pointer drag on the first resizable panel.
panel=bench.query('.resizable-component')
handle=bench.query('.resize-handle')
if panel and handle:
    before=panel['width']
    x=handle['x']+handle['width']/2; y=handle['y']+handle['height']/2
    bench.input({'kind':'drag','x':x,'y':y,'dx':35,'dy':0})
    time.sleep(.5)
    after_pos=(bench.query('.resizable-component') or {}).get('width')
    bench.input({'kind':'drag','x':x+35,'y':y,'dx':-35,'dy':0})
    time.sleep(.5)
    after_neg=(bench.query('.resizable-component') or {}).get('width')
    results['dragResize']={'before':before,'afterIncrease':after_pos,'afterDecrease':after_neg,'pass':after_pos != before or after_neg != after_pos}
else:
    results['dragResize']={'pass':False,'reason':'resizable handle missing'}

# Native input clipboard editing through real injected key events.
field=wait_query(bench,'.summary-field input',timeout=8)
bench.click_rect(field)
time.sleep(.3)
for ch in 'abc':
    bench.key(ch)
    time.sleep(.08)
time.sleep(.4)
typed=(bench.query('.summary-field input') or {}).get('value')
bench.key('a',control=True); time.sleep(.25)
bench.key('c',control=True); time.sleep(.45)
bench.key('x',control=True); time.sleep(.45)
cut=(bench.query('.summary-field input') or {}).get('value')
bench.key('v',control=True); time.sleep(.6)
pasted=(bench.query('.summary-field input') or {}).get('value')
results['copyPaste']={'typed':typed,'afterCut':cut,'afterPaste':pasted,'pass':typed=='abc' and cut=='' and pasted=='abc'}

print('[bench-validation] '+json.dumps(results,sort_keys=True))
failed=[k for k,v in results.items() if v is not True and isinstance(v,dict) and v.get('pass') is False]
if not results['complexDiff'].get('syntaxToken') or not results['dialogFocus'].get('containsActive') or results['dialogEscape'] is not True or failed:
    print('[bench-validation] incomplete', file=sys.stderr)
    sys.exit(1)
