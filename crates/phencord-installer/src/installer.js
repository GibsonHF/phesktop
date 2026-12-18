let snapshot = null;
let latestReleaseUrl = '';
let selectedIdx = 0; // 0..installs.length-1, or installs.length for custom location
let customPath = '';

function send(obj) {
  window.ipc.postMessage(JSON.stringify(obj));
}

function selectedPath() {
  if (!snapshot) return '';
  if (selectedIdx < snapshot.installs.length) {
    return snapshot.installs[selectedIdx].path;
  }
  return customPath.trim();
}

function updateButtons() {
  const hasTarget = !!selectedPath();
  const cur = snapshot && selectedIdx < snapshot.installs.length ? snapshot.installs[selectedIdx] : null;
  document.getElementById('installBtn').disabled = !hasTarget;
  document.getElementById('repairBtn').disabled = !hasTarget;
  document.getElementById('uninstallBtn').disabled = !hasTarget || (cur ? !cur.is_patched : false);
}

function renderList() {
  const list = document.getElementById('installList');
  const installs = snapshot?.installs || [];
  const frag = document.createDocumentFragment();

  if (installs.length === 0) {
    const empty = document.createElement('div');
    empty.className = 'empty-note';
    empty.append('No Discord Phoenix installs found. Click ');
    const strong = document.createElement('strong');
    strong.textContent = 'Download Phoenix';
    empty.append(
      strong,
      ' below to fetch the official build from Discord, or enter a custom location.'
    );
    frag.appendChild(empty);
  }

  installs.forEach((inst, i) => {
    const row = document.createElement('div');
    row.className = selectedIdx === i ? 'install-row selected' : 'install-row';
    row.dataset.idx = String(i);

    const radioLine = document.createElement('div');
    radioLine.className = 'radio-line';

    const dot = document.createElement('span');
    dot.className = 'radio-dot';
    radioLine.appendChild(dot);

    const labelSpan = document.createElement('span');
    labelSpan.textContent = String(inst.label ?? '');
    radioLine.appendChild(labelSpan);

    if (inst.is_patched) {
      const badge = document.createElement('span');
      badge.className = 'badge-installed';
      badge.textContent = '[Phencord Installed]';
      radioLine.appendChild(badge);
    }

    const pathDiv = document.createElement('div');
    pathDiv.className = 'install-path';
    pathDiv.textContent = String(inst.path ?? '');

    row.append(radioLine, pathDiv);
    row.addEventListener('click', () => {
      selectedIdx = i;
      renderList();
      updateButtons();
    });
    frag.appendChild(row);
  });

  const customIdx = installs.length;
  const customRow = document.createElement('div');
  customRow.className = selectedIdx === customIdx ? 'install-row selected' : 'install-row';
  customRow.dataset.idx = String(customIdx);

  const customRadioLine = document.createElement('div');
  customRadioLine.className = 'radio-line';

  const customDot = document.createElement('span');
  customDot.className = 'radio-dot';
  const customLabel = document.createElement('span');
  customLabel.textContent = 'Custom Install Location';
  customRadioLine.append(customDot, customLabel);
  customRow.appendChild(customRadioLine);

  let customInp = null;
  if (selectedIdx === customIdx) {
    customInp = document.createElement('input');
    customInp.className = 'custom-input';
    customInp.id = 'customInput';
    customInp.type = 'text';
    customInp.placeholder = '/Applications/Discord Development.app';
    customInp.value = customPath;
    customInp.addEventListener('input', () => {
      customPath = customInp.value;
      updateButtons();
    });
    customRow.appendChild(customInp);
  }

  customRow.addEventListener('click', (e) => {
    if (e.target && e.target.id === 'customInput') return;
    selectedIdx = customIdx;
    renderList();
    updateButtons();
  });
  frag.appendChild(customRow);

  list.replaceChildren(frag);
  if (customInp) {
    customInp.focus();
  }
  updateButtons();
}

function openModal({ title, msg, extra, kind, busy, launchPath, releaseUrl }) {
  const bd = document.getElementById('modalBackdrop');
  const t = document.getElementById('modalTitle');
  const m = document.getElementById('modalMsg');
  const ex = document.getElementById('modalExtra');
  const sp = document.getElementById('modalSpinner');
  const acts = document.getElementById('modalActions');

  t.textContent = title;
  t.className = 'modal-title' + (kind === 'err' ? ' err' : kind === 'ok' ? ' ok' : '');
  m.textContent = msg || '';
  sp.style.display = busy ? 'block' : 'none';

  if (extra) {
    ex.textContent = extra;
    ex.style.display = 'block';
  } else {
    ex.style.display = 'none';
  }

  acts.replaceChildren();
  if (!busy) {
    if (launchPath) {
      const lbtn = document.createElement('button');
      lbtn.className = 'btn-secondary';
      lbtn.style.background = 'var(--green)';
      lbtn.style.color = 'var(--bg-dim)';
      lbtn.style.borderColor = 'var(--green)';
      lbtn.textContent = 'Launch Phencord';
      lbtn.onclick = () => send({ action: 'launch', path: launchPath, safe: false });
      acts.appendChild(lbtn);
    }
    if (releaseUrl) {
      const rbtn = document.createElement('button');
      rbtn.className = 'btn-secondary';
      rbtn.style.background = 'var(--yellow)';
      rbtn.style.color = 'var(--bg-dim)';
      rbtn.style.borderColor = 'var(--yellow)';
      rbtn.textContent = 'Open Release Page';
      rbtn.onclick = () => send({ action: 'open_url', url: releaseUrl });
      acts.appendChild(rbtn);
    }
    const closeBtn = document.createElement('button');
    closeBtn.className = 'btn-secondary';
    closeBtn.textContent = 'Close';
    closeBtn.onclick = () => bd.classList.remove('open');
    acts.appendChild(closeBtn);
  }
  bd.classList.add('open');
}

window.__phencordEvent = function(evt) {
  if (evt.type === 'busy') {
    openModal({ title: 'Please Wait...', msg: evt.label, busy: true });
    return;
  }
  if (evt.type === 'snapshot') {
    snapshot = evt.data;
    document.getElementById('installerVer').textContent = `Installer v${snapshot.version} (${snapshot.os}/${snapshot.arch})`;
    if (snapshot.installs.length > 0 && selectedIdx > snapshot.installs.length) {
      selectedIdx = 0;
    }
    renderList();
    return;
  }
  if (evt.type === 'update') {
    const d = evt.data;
    const el = document.getElementById('releaseStatus');
    const latest = String(d.latest ?? '');
    latestReleaseUrl = typeof d.url === 'string' ? d.url : '';
    if (d.has_update) {
      const strong = document.createElement('strong');
      strong.className = 'tag-yellow';
      strong.textContent = `v${latest}`;
      const btn = document.createElement('button');
      btn.className = 'update-btn';
      btn.type = 'button';
      if (d.can_self_update) {
        btn.textContent = 'Update Installer';
        btn.onclick = () => send({ action: 'self_update' });
      } else {
        btn.textContent = 'Download Update';
        btn.onclick = () => {
          if (latestReleaseUrl) send({ action: 'open_url', url: latestReleaseUrl });
        };
      }
      el.replaceChildren('Latest Phencord: ', strong, btn);
    } else {
      const span = document.createElement('span');
      span.className = 'tag-green';
      span.textContent = '(Up to date)';
      el.replaceChildren(`Latest Phencord: v${latest} `, span);
    }
    return;
  }
  if (evt.type === 'update_err') {
    const el = document.getElementById('releaseStatus');
    const span = document.createElement('span');
    span.className = 'tag-yellow';
    span.textContent = 'Local Dev Build';
    el.replaceChildren(span);
    return;
  }
  if (evt.type === 'sigscan') {
    const s = evt.data;
    const lines = [
      `Format:      ${s.format} / ${s.arch} (${s.function_count} functions)`,
      `access_gate: ${s.access_gate_ok ? 'OK' : 'FAIL'} - ${s.access_gate_detail}`,
      `mana_theme:  ${s.mana_theme_ok ? 'OK' : 'FAIL'} - ${s.mana_theme_detail}`,
      `gateway:     ${s.gateway_ok ? 'OK' : 'FAIL'} - ${s.gateway_detail}`,
      `settings:    ${s.settings_ok ? 'OK' : 'FAIL'} - ${s.settings_detail}`,
    ].join('\n');
    openModal({
      title: 'Compatibility Check',
      msg: s.access_gate_ok && s.mana_theme_ok ? 'This Discord Phoenix build is compatible with Phencord.' : 'Some signatures did not match.',
      extra: lines,
      kind: s.access_gate_ok && s.mana_theme_ok ? 'ok' : 'err'
    });
    return;
  }
  if (evt.type === 'modal_success') {
    openModal({
      title: evt.title,
      msg: evt.message,
      extra: evt.extra,
      kind: 'ok',
      launchPath: evt.launch_path
    });
    return;
  }
  if (evt.type === 'modal_error') {
    openModal({
      title: evt.title || 'Oh No :(',
      msg: evt.message,
      kind: 'err',
      releaseUrl: evt.offer_release_url ? latestReleaseUrl : ''
    });
  }
};

document.getElementById('refreshBtn').addEventListener('click', () => send({ action: 'init' }));
document.getElementById('installBtn').addEventListener('click', () => {
  const p = selectedPath();
  if (p) send({ action: 'install', path: p, repair: false });
});
document.getElementById('repairBtn').addEventListener('click', () => {
  const p = selectedPath();
  if (p) send({ action: 'install', path: p, repair: true });
});
document.getElementById('uninstallBtn').addEventListener('click', () => {
  const p = selectedPath();
  if (p) send({ action: 'uninstall', path: p });
});
document.getElementById('phoenixBtn').addEventListener('click', () => send({ action: 'download_phoenix' }));
document.getElementById('sigscanLink').addEventListener('click', () => {
  const p = selectedPath();
  if (p) send({ action: 'scan', path: p });
});
document.getElementById('launchLink').addEventListener('click', () => {
  const p = selectedPath();
  if (p) send({ action: 'launch', path: p, safe: false });
});
document.getElementById('safeLink').addEventListener('click', () => {
  const p = selectedPath();
  if (p) send({ action: 'launch', path: p, safe: true });
});

window.addEventListener('keydown', (e) => {
  const isMac = snapshot ? snapshot.os === 'macos' : /Mac/i.test(navigator.platform || '');
  if (!isMac || !e.metaKey || e.ctrlKey || e.altKey || e.shiftKey) return;
  const key = (e.key || '').toLowerCase();
  const isNonAsciiChar = key.length === 1 && key.charCodeAt(0) >= 128;
  const isQuitKey =
    key === 'q' ||
    key === 'w' ||
    (isNonAsciiChar && (e.code === 'KeyQ' || e.code === 'KeyW'));
  if (isQuitKey) {
    e.preventDefault();
    send({ action: 'quit' });
  }
});

send({ action: 'init' });
send({ action: 'check_update' });
