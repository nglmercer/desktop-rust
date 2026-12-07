#!/usr/bin/env python3
"""Guided real-input gpuijs demo for desktop-rust.

The script intentionally moves slowly enough for screen recording while still
emitting machine-readable pass/fail results for agents.
"""
import json
import os
import socket
import subprocess
import sys
import time

sock_path = sys.argv[1] if len(sys.argv) > 1 else '/tmp/gpuijs-guided-bench.sock'
repo_path = sys.argv[2] if len(sys.argv) > 2 else os.environ.get('GPUIJS_GUIDED_REPO', '')
pace = float(os.environ.get('GPUIJS_GUIDED_PACE', '1.0'))

class Bench:
    def __init__(self, path):
        self.sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        self.sock.connect(path)
        self.file = self.sock.makefile('r')
        self.next_id = 1

    def cmd(self, payload, timeout=10):
        ident = self.next_id
        self.next_id += 1
        self.sock.sendall((json.dumps({'id': ident, **payload}) + '\n').encode())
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
        return self.cmd({'cmd': 'query', 'selector': selector, 'index': index}).get('rect')

    def input(self, value):
        return self.cmd({'cmd': 'input', 'input': value}, timeout=12)

    def click_rect(self, rect):
        self.input({'kind': 'click', 'x': rect['x'] + rect['width'] / 2, 'y': rect['y'] + rect['height'] / 2})

    def key(self, text, **modifiers):
        self.input({'kind': 'key', 'text': text, 'modifiers': {k: bool(v) for k, v in modifiers.items()}})


def wait_query(bench, selector, timeout=15, index=0):
    deadline = time.time() + timeout
    while time.time() < deadline:
        try:
            rect = bench.query(selector, index)
            if rect:
                return rect
        except Exception:
            pass
        time.sleep(0.2)
    raise RuntimeError(f'timed out waiting for {selector}')


def wait_gone(bench, selector, timeout=8):
    deadline = time.time() + timeout
    while time.time() < deadline:
        if not bench.query(selector):
            return True
        time.sleep(0.2)
    return False


VIEWPORT_WIDTH = int(os.environ.get('GPUIJS_GUIDED_WIDTH', '1180'))
VIEWPORT_HEIGHT = int(os.environ.get('GPUIJS_GUIDED_HEIGHT', '760'))


def modal_geometry(rect):
    width = rect.get('width') or 0
    height = rect.get('height') or 0
    expected_x = (VIEWPORT_WIDTH - width) / 2
    expected_y = (VIEWPORT_HEIGHT - height) / 2
    dx = abs((rect.get('x') or 0) - expected_x)
    dy = abs((rect.get('y') or 0) - expected_y)
    return {
        'x': rect.get('x'),
        'y': rect.get('y'),
        'width': width,
        'height': height,
        'expectedX': expected_x,
        'expectedY': expected_y,
        'centered': width > 0 and height > 0 and dx <= 8 and dy <= 8,
    }


def file_row_with_text(bench, text, limit=30):
    for index in range(limit):
        row = bench.query('.file', index)
        if not row:
            return None
        if text in (row.get('text') or ''):
            return row
    return None


def git_output(repo, *args):
    if not repo:
        return ''
    try:
        return subprocess.check_output(['git', '-C', repo, *args], text=True, timeout=5).strip()
    except Exception:
        return ''


results = {}
bench = Bench(sock_path)
step_count = 10

def step(number, title):
    print(f'[guided-demo {number}/{step_count}] {title}', flush=True)
    time.sleep(pace)

def type_text(text, delay=0.06):
    for character in text:
        bench.key(character)
        time.sleep(delay)

step(1, 'main repository UI, complex diff and syntax highlighting')
# Select the large TypeScript fixture if another changed file is initially selected.
wait_query(bench, '.summary-field input', timeout=15)
file_rows = []
clicked_complex = False
for attempt in range(25):
    file_rows = []
    for index in range(12):
        file_row = bench.query('.file', index)
        if not file_row:
            break
        file_rows.append({'index': index, 'text': file_row.get('text'), 'y': file_row.get('y')})
        if 'complex.ts' in (file_row.get('text') or ''):
            bench.click_rect(file_row)
            clicked_complex = True
            break
    if file_rows:
        break
    time.sleep(0.2)
if clicked_complex:
    time.sleep(pace)
print('[guided-demo] changed files ' + json.dumps({'rows': file_rows, 'clickedComplex': clicked_complex}), flush=True)
diff = wait_query(bench, '.diff-container', timeout=20)
token = None
for _ in range(40):
    token = bench.query('.cm-keyword') or bench.query('.cm-def') or bench.query('.cm-variable')
    if token:
        break
    time.sleep(0.25)
results['complexDiff'] = {
    'rendered': True,
    'syntaxToken': bool(token),
    'height': diff.get('height'),
    'scrollHeight': diff.get('scrollHeight'),
    'pass': bool(token) and (diff.get('height') or 0) > 100,
}

step(2, 'wheel scrolling through the virtualized diff')
scroll_selector = None
scroll_rect = None
for _ in range(40):
    for selector in ['.ReactVirtualized__List', '.ReactVirtualized__Grid', '.diff-container', '.side-by-side-diff-container']:
        rect = bench.query(selector)
        if rect and rect.get('scrollHeight', 0) > rect.get('height', 0) + 20 and rect.get('width', 0) > 500:
            scroll_selector = selector
            scroll_rect = rect
            break
    if scroll_rect:
        break
    time.sleep(0.25)
if not scroll_rect:
    results['diffScroll'] = {'pass': False, 'reason': 'no scrollable virtualized diff container'}
else:
    before = scroll_rect.get('scrollTop', 0)
    for _ in range(4):
        bench.input({'kind': 'wheel', 'x': scroll_rect['x'] + scroll_rect['width'] / 2, 'y': scroll_rect['y'] + scroll_rect['height'] / 2, 'dy': 125})
        time.sleep(0.18)
    time.sleep(pace)
    after_rect = bench.query(scroll_selector) or {}
    results['diffScroll'] = {'selector': scroll_selector, 'before': before, 'after': after_rect.get('scrollTop'), 'pass': after_rect.get('scrollTop', 0) > before}

step(3, 'History and Changes tabs with real pointer input')
history = bench.query('#history-tab')
changes = bench.query('#changes-tab')
if history and changes:
    bench.click_rect(history)
    time.sleep(pace)
    history_visible = bool(bench.query('#commit-list') or bench.query('.history'))
    bench.click_rect(changes)
    time.sleep(pace)
    changes_visible = bool(wait_query(bench, '.diff-container', timeout=8))
    results['tabs'] = {'historyVisible': history_visible, 'changesVisible': changes_visible, 'pass': history_visible and changes_visible}
else:
    results['tabs'] = {'pass': False, 'reason': 'tab labels missing'}

step(4, 'Create Branch dialog: focus, typing, submission and checkout')
branch_name = os.environ.get('GPUIJS_GUIDED_BRANCH') or f'demo-{int(time.time()) % 100000}'
bench.key('n', control=True, shift=True)
time.sleep(pace)
dialog = wait_query(bench, '#create-branch', timeout=8)
dialog_geometry = modal_geometry(dialog)
focus = {'containsActive': dialog.get('containsActive'), 'active': dialog.get('active')}
type_text(branch_name)
time.sleep(0.9)
bench.key('Enter')
time.sleep(2.2)
closed = wait_gone(bench, '#create-branch', timeout=8)
# Creating a branch with working-tree changes opens the stash/keep-changes
# decision dialog. Move the changes with the new branch so the diff remains
# visible for the rest of the demo.
time.sleep(0.8)
stash_dialog = bench.query('#stash-changes')
stash_geometry = modal_geometry(stash_dialog) if stash_dialog else None
stash_handled = False
move_choice = None
if stash_dialog:
    move_choice = bench.query('#stash-changes input', 1)
    if move_choice:
        bench.click_rect(move_choice)
        time.sleep(0.4)
        move_choice = bench.query('#stash-changes input', 1) or move_choice
    ok_button = bench.query('#stash-changes button[type="submit"]', 0)
    if ok_button:
        bench.click_rect(ok_button)
    else:
        bench.key('Enter')
    time.sleep(2.0)
    stash_handled = wait_gone(bench, '#stash-changes', timeout=8)
else:
    stash_handled = True
current = git_output(repo_path, 'branch', '--show-current')
modals_centered = dialog_geometry['centered'] and (stash_geometry is None or stash_geometry['centered'])
results['createBranch'] = {
    **focus,
    'branch': branch_name,
    'closed': closed,
    'modalGeometry': dialog_geometry,
    'stashModalGeometry': stash_geometry,
    'stashDialogSeen': bool(stash_dialog),
    'moveChoiceChecked': bool(move_choice and move_choice.get('checked')),
    'stashDialogHandled': stash_handled,
    'currentBranch': current,
    'pass': bool(focus['containsActive']) and closed and stash_handled and modals_centered and (not repo_path or current == branch_name),
}
print('[guided-demo] createBranch ' + json.dumps(results['createBranch'], sort_keys=True), flush=True)

step(5, 'Preferences accelerator and dialog dismissal')
bench.key(',', control=True)
time.sleep(pace)
preferences = wait_query(bench, '#preferences', timeout=8)
preferences_geometry = modal_geometry(preferences)
bench.key('Escape')
time.sleep(pace)
escape_closed = wait_gone(bench, '#preferences', timeout=5)
results['preferences'] = {
    'opened': True,
    'containsActive': preferences.get('containsActive'),
    'modalGeometry': preferences_geometry,
    'escapeClosed': escape_closed,
    'pass': bool(preferences.get('containsActive')) and preferences_geometry['centered'] and escape_closed,
}

step(6, 'pointer drag on a resizable panel')
panel = bench.query('.resizable-component')
handle = bench.query('.resize-handle')
if panel and handle:
    before = panel['width']
    x = handle['x'] + handle['width'] / 2
    y = handle['y'] + handle['height'] / 2
    bench.input({'kind': 'drag', 'x': x, 'y': y, 'dx': 35, 'dy': 0})
    time.sleep(pace)
    increased = (bench.query('.resizable-component') or {}).get('width')
    bench.input({'kind': 'drag', 'x': x + 35, 'y': y, 'dx': -35, 'dy': 0})
    time.sleep(pace)
    restored = (bench.query('.resizable-component') or {}).get('width')
    results['dragResize'] = {'before': before, 'afterIncrease': increased, 'afterRestore': restored, 'pass': increased != before or restored != increased}
else:
    results['dragResize'] = {'pass': False, 'reason': 'resizable handle missing'}

step(7, 'native typing, selection, copy, cut and paste')
field = wait_query(bench, '.summary-field input', timeout=8)
bench.click_rect(field)
time.sleep(0.3)
type_text('abc', delay=0.1)
time.sleep(0.4)
typed = (bench.query('.summary-field input') or {}).get('value')
bench.key('a', control=True)
time.sleep(0.25)
bench.key('c', control=True)
time.sleep(0.45)
bench.key('x', control=True)
time.sleep(0.45)
cut = (bench.query('.summary-field input') or {}).get('value')
bench.key('v', control=True)
time.sleep(0.6)
pasted = (bench.query('.summary-field input') or {}).get('value')
results['copyPaste'] = {'typed': typed, 'afterCut': cut, 'afterPaste': pasted, 'pass': typed == 'abc' and cut == '' and pasted == 'abc'}
# Leave the field clean for the final video frame.
bench.key('a', control=True)
time.sleep(0.2)
bench.key('Backspace')
time.sleep(0.4)

step(8, 'automatic refresh after an external filesystem change')
external_name = 'external-refresh.ts'
external_row = None
if repo_path:
    with open(os.path.join(repo_path, external_name), 'w', encoding='utf-8') as external_file:
        external_file.write('export const externalRefresh = "visible without restarting"\n')
    for _ in range(32):
        external_row = file_row_with_text(bench, external_name)
        if external_row:
            break
        time.sleep(0.5)
if external_row:
    bench.click_rect(external_row)
    time.sleep(pace)
    refresh_diff_visible = bool(bench.query('.diff-container'))
else:
    refresh_diff_visible = False
results['externalRefresh'] = {
    'file': external_name,
    'fileAppeared': bool(external_row),
    'diffRendered': refresh_diff_visible,
    'pass': bool(external_row) and refresh_diff_visible,
}

step(9, 'end-to-end commit through the native form and History update')
before_count_text = git_output(repo_path, 'rev-list', '--count', 'HEAD')
try:
    before_count = int(before_count_text)
except ValueError:
    before_count = 0
summary = 'Guided demo commit'
field = wait_query(bench, '.summary-field input', timeout=8)
bench.click_rect(field)
time.sleep(0.3)
type_text(summary, delay=0.045)
time.sleep(0.8)
summary_value = (bench.query('.summary-field input') or {}).get('value')
commit_button = None
for _ in range(16):
    candidate = bench.query('.commit-button')
    if candidate and not candidate.get('disabled'):
        commit_button = candidate
        break
    time.sleep(0.25)
if commit_button:
    bench.click_rect(commit_button)
after_count = before_count
for _ in range(30):
    time.sleep(0.5)
    try:
        after_count = int(git_output(repo_path, 'rev-list', '--count', 'HEAD') or before_count)
    except ValueError:
        after_count = before_count
    if after_count > before_count:
        break
commit_created = after_count > before_count
error_dialog = bench.query('dialog') if not commit_created else None
error_text = ((error_dialog or {}).get('text') or '')[:240]
history_shows_commit = False
if commit_created:
    history = bench.query('#history-tab')
    if history:
        bench.click_rect(history)
        time.sleep(pace)
        first_commit = bench.query('.commit')
        history_shows_commit = summary in ((first_commit or {}).get('text') or '')
        changes = bench.query('#changes-tab')
        if changes:
            bench.click_rect(changes)
            time.sleep(0.5)
clean_rows = not bench.query('.file')
results['commitFlow'] = {
    'summary': summary,
    'summaryValue': summary_value,
    'commitButton': bool(commit_button),
    'commitButtonDisabled': (commit_button or {}).get('disabled'),
    'beforeCount': before_count,
    'afterCount': after_count,
    'commitCreated': commit_created,
    'errorDialog': error_text,
    'historyShowsCommit': history_shows_commit,
    'workingTreeRowsCleared': clean_rows,
    'pass': commit_created and history_shows_commit and clean_rows,
}

step(10, 'final validation summary')
failed = []
for name, value in results.items():
    if not isinstance(value, dict) or value.get('pass') is not True:
        failed.append(name)

print('[guided-demo] ' + json.dumps(results, sort_keys=True), flush=True)
if failed:
    print('[guided-demo] incomplete: ' + ','.join(failed), file=sys.stderr, flush=True)
    sys.exit(1)
print('[guided-demo] all checks passed', flush=True)
