'use strict';
/* LiteClip Social: 3-Column Discord-meets-LiteClip Hub
   (Home: Friends + DMs + Group Chats + Calling | Servers: Clips + Albums + Text + Voice) */
(() => {
  const LC = window.LC;
  if (!LC) return;
  const {
    $, $$, E, S, SET, isNative, store,
    call, runJob, icon, LOGO, esc, h, clamp, plural,
    fmtDate, fmtDur, fmtSize,
    openModal, confirmDialog, openMenu, closeMenu, dropdown, setDropLabel,
    toast, navigateTo, show, renderSettings, flushAudioMix,
  } = LC;

  const REACTIONS = [
    ['fire', '🔥'],
    ['skull', '💀'],
    ['laugh', '😂'],
    ['clap', '👏'],
    ['heart', '❤️'],
  ];
  const QUICK_MSG_REACTIONS = ['🔥', '😂', '❤️'];
  const EMOJI_PICKER_LIST = [
    '🔥', '😂', '❤️', '💀', '👏', '👍',
    '👎', '😭', '🤣', '😎', '🫡', '🤝',
    '🎯', '🏆', '💯', '🎮', '⚡', '🚀',
    '👀', '🙌', '🙏', '🤯', '😤', '🥳',
    '😈', '🤡', '🥶', '🫶', '✅', '❌',
  ];
  const SERVER_COLORS = ['#e5484d', '#6366f1', '#3b82f6', '#10b981', '#f59e0b', '#ec4899', '#8b5cf6', '#06b6d4'];

  const loadMutedSet = () => {
    try {
      const raw = JSON.parse(store.get('mutedChannels') || '[]');
      return new Set(Array.isArray(raw) ? raw.filter(x => typeof x === 'string') : []);
    } catch { return new Set(); }
  };

  const SO = {
    user: null,
    status: store.get('status') || 'online', // 'online' | 'idle' | 'dnd'
    serverHealth: null,
    authMode: 'login',
    showCustomServer: false,

    // 3-column navigation state — always start on Home (Friends & DMs)
    space: 'home', // 'home' | 'squad'
    homeSection: 'friends', // 'friends' | 'dm'
    friendsTab: 'online', // 'online' | 'all' | 'pending' | 'blocked' | 'add'
    section: 'clips', // 'clips' | 'channel' (when space === 'squad')

    squads: [],
    activeSquadId: null,
    squadDetail: null,
    activeAlbumId: null,
    activeChannelId: null,
    activeDm: null,

    squadClips: [],
    squadQuery: '',
    messages: new Map(), // channelId -> ChatMessage[]
    dms: [],
    friends: [],
    blocked: [],
    revealedBlockedMsgs: new Set(),
    mutedChannels: loadMutedSet(),
    searchUsers: [],
    friendSearchText: '',
    friendSearchTimer: 0,
    friendSearchReq: 0,
    showMembers: true,

    // Rich chat transient state
    replyTo: null, // ChatMessage | null
    editingMsg: null, // ChatMessage | null
    chatSearch: '',
    chatSearchResults: null, // ChatMessage[] | null
    chatSearchTimer: 0,
    showPins: false,
    pinnedMsgs: [],
    typing: new Map(), // channelId -> Map<userId, { name, until }>
    lastTypingSent: 0,
    unread: new Set(), // channelId

    // Voice & calling
    voice: { connected: false, channelId: null, channelLabel: null, muted: false, deafened: false, speaking: false, pingMs: 0, peers: [], rooms: [] },
    peerVolumes: new Map(), // userId -> { volume: 0..3, muted: bool }
    incomingCall: null, // { channel_id, channel_name, is_group, caller }
    incomingCallAt: 0,
    incomingCallSawParticipants: false,
    callStartedAt: new Map(), // channelId -> { by, ts }
    callRinging: new Map(), // channelId -> { ids: Set<userId>, until: number, timer: number }
    ringTimer: 0,
    ringStopTimer: 0,

    audioDevices: { inputs: [], outputs: [] },
    loadedDevices: false,
    initialDataLoaded: false,
  };

  const initial = name => String(name || '?').trim().charAt(0).toUpperCase() || '?';
  const initials2 = name => {
    const parts = String(name || '?').trim().split(/\s+/).filter(Boolean);
    if (parts.length >= 2) return (parts[0][0] + parts[1][0]).toUpperCase();
    return String(name || '?').trim().slice(0, 2).toUpperCase() || '?';
  };
  const avatarColor = c => (/^#[0-9a-f]{6}$/i.test(c || '') ? c : '#e5484d');
  const serverBase = () => (S.state?.settings?.serverUrl || 'https://liteclip.labeltranslator.com').replace(/\/+$/, '');
  const resolveAvatarUrl = url => {
    const raw = String(url || '').trim();
    if (!raw) return '';
    if (/^(https?:|data:|blob:)/i.test(raw)) return raw;
    return `${serverBase()}${raw.startsWith('/') ? '' : '/'}${raw}`;
  };
  const avatarInner = (name, url) => {
    const src = resolveAvatarUrl(url);
    return src ? `<img class="av-img" src="${esc(src)}" alt="" draggable="false">` : esc(initial(name));
  };
  const setAvatarEl = (el, name, color, url) => {
    if (!el) return;
    const src = resolveAvatarUrl(url);
    el.style.background = src ? '#14151a' : avatarColor(color);
    if (src) {
      let img = el.querySelector('img.av-img');
      if (!img) {
        el.innerHTML = `<img class="av-img" src="${esc(src)}" alt="" draggable="false">`;
      } else if (img.getAttribute('src') !== src) {
        img.setAttribute('src', src);
      }
    } else {
      el.textContent = initial(name);
    }
  };
  const dmTitle = dm => {
    if (!dm) return 'Direct Message';
    if (dm.is_group) return dm.name || (dm.members || []).filter(m => m.id !== SO.user?.id).map(m => m.display_name || m.username).join(', ') || 'Group Chat';
    return dm.peer?.display_name || dm.peer?.username || 'Direct Message';
  };
  const activeChannel = () => {
    if (SO.space === 'home' && SO.homeSection === 'dm') return SO.activeDm?.channel_id || null;
    if (SO.space === 'squad' && SO.section === 'channel') return SO.activeChannelId || null;
    return null;
  };
  const statusLabel = s => ({ online: 'Online', idle: 'Idle', dnd: 'Do Not Disturb', offline: 'Offline' }[s] || 'Online');
  const userStatus = u => {
    if (!u) return 'offline';
    if (u.status && u.status !== 'offline') return u.online === false ? 'offline' : u.status;
    return u.online ? 'online' : 'offline';
  };
  const statusDotClass = u => {
    const st = userStatus(u);
    if (st === 'online') return ' on';
    if (st === 'idle') return ' idle';
    if (st === 'dnd') return ' dnd';
    return '';
  };
  const isBlocked = uid => !!uid && SO.blocked.some(u => u.id === uid);
  const isChannelMuted = chId => !!chId && SO.mutedChannels.has(chId);
  function syncMutedChannels() {
    store.set('mutedChannels', JSON.stringify([...SO.mutedChannels]));
    call('setMutedChannels', { channelIds: [...SO.mutedChannels] }).catch(() => {});
  }
  function toggleChannelMute(chId, label) {
    if (!chId) return;
    if (SO.mutedChannels.has(chId)) {
      SO.mutedChannels.delete(chId);
      toast(`Unmuted ${label || 'channel'}`, 'info');
    } else {
      SO.mutedChannels.add(chId);
      SO.unread.delete(chId);
      toast(`Muted notifications for ${label || 'channel'}`, 'info');
    }
    syncMutedChannels();
    renderAllSocial();
  }
  function sameDay(a, b) {
    const da = new Date(a), db = new Date(b);
    return da.getFullYear() === db.getFullYear() && da.getMonth() === db.getMonth() && da.getDate() === db.getDate();
  }
  function formatDayDivider(ms) {
    const d = new Date(ms);
    const today = new Date();
    if (sameDay(d, today)) return 'Today';
    const yest = new Date(today);
    yest.setDate(today.getDate() - 1);
    if (sameDay(d, yest)) return 'Yesterday';
    return d.toLocaleDateString(undefined, { month: 'long', day: 'numeric', year: 'numeric' });
  }
  function formatMessageContent(raw) {
    if (!raw) return '';
    // Extract fenced code blocks first so inner text stays verbatim.
    const blocks = [];
    let s = String(raw).replace(/```(?:[a-z0-9_-]+\n)?([\s\S]*?)```/gi, (_, code) => {
      blocks.push(`<pre>${esc(code.replace(/\n$/, ''))}</pre>`);
      return `\x00BLK${blocks.length - 1}\x00`;
    });
    const inlines = [];
    s = s.replace(/`([^`\n]+)`/g, (_, code) => {
      inlines.push(`<code>${esc(code)}</code>`);
      return `\x00INL${inlines.length - 1}\x00`;
    });
    s = esc(s);
    // Auto-link http(s) URLs safely.
    s = s.replace(/\b(https?:\/\/[^\s<>"'`]+)/gi, url => {
      const clean = url.replace(/[.,!?;:)\]]+$/, '');
      const trail = url.slice(clean.length);
      return `<a href="${clean}" data-ext-url="${clean}">${clean}</a>${trail}`;
    });
    s = s.replace(/\*\*([^*\n]+)\*\*/g, '<strong>$1</strong>');
    s = s.replace(/~~([^~\n]+)~~/g, '<del>$1</del>');
    s = s.replace(/(^|[\s(])\*([^*\n]+)\*(?=[\s).,!?:;]|$)/g, '$1<em>$2</em>');
    s = s.replace(/\x00INL(\d+)\x00/g, (_, i) => inlines[+i] || '');
    s = s.replace(/\x00BLK(\d+)\x00/g, (_, i) => blocks[+i] || '');
    return s;
  }
  function findKnownUserById(uid, fallback) {
    if (!uid) return fallback || null;
    if (SO.user?.id === uid) return { ...SO.user, status: SO.status, online: true };
    const fr = SO.friends.find(f => f.user.id === uid);
    if (fr) return fr.user;
    const blk = SO.blocked.find(u => u.id === uid);
    if (blk) return blk;
    for (const dm of SO.dms) {
      if (dm.peer?.id === uid) return dm.peer;
      const m = (dm.members || []).find(x => x.id === uid);
      if (m) return m;
    }
    const sm = (SO.squadDetail?.members || []).find(m => m.user.id === uid);
    if (sm) return sm.user;
    return fallback || null;
  }

  let activeEmojiPop = null;
  function closeEmojiPop() {
    if (activeEmojiPop) { activeEmojiPop.remove(); activeEmojiPop = null; }
  }
  document.addEventListener('pointerdown', e => {
    if (activeEmojiPop && !e.target.closest('.emoji-pop')) closeEmojiPop();
  });
  document.addEventListener('keydown', e => {
    if (e.key === 'Escape' && activeEmojiPop) { e.stopPropagation(); closeEmojiPop(); }
    if ((e.ctrlKey || e.metaKey) && e.key.toLowerCase() === 'k' && SO.user && !e.altKey) {
      e.preventDefault();
      openQuickSwitcher();
    }
  });
  function openEmojiPicker(anchor, onPick) {
    closeEmojiPop();
    const pop = h(`<div class="emoji-pop" role="dialog" aria-label="Emoji picker">
      <div class="emoji-grid">${EMOJI_PICKER_LIST.map(em => `<button class="emoji-btn" type="button" data-em="${em}">${em}</button>`).join('')}</div>
    </div>`);
    document.body.appendChild(pop);
    activeEmojiPop = pop;
    const rect = anchor.getBoundingClientRect();
    const pr = pop.getBoundingClientRect();
    const left = clamp(rect.right - pr.width, 10, innerWidth - pr.width - 10);
    const above = rect.top - pr.height - 8;
    const top = above > 10 ? above : Math.min(rect.bottom + 8, innerHeight - pr.height - 10);
    pop.style.left = `${left}px`;
    pop.style.top = `${top}px`;
    pop.addEventListener('click', e => {
      const btn = e.target.closest('[data-em]');
      if (!btn) return;
      const em = btn.dataset.em;
      closeEmojiPop();
      onPick(em);
    });
  }

  /* ============================================================
     Sidebar Dock: Unified Discord Voice Connected + User Profile Tray
     ============================================================ */
  function renderSidebarSocial() {
    const st = S.state;
    const u = SO.user;

    if (u) {
      setAvatarEl(E.acctAv, u.display_name || u.username, u.avatar_color, u.avatar_url);
      E.acctName.textContent = u.display_name || u.username;
      E.acctSub.textContent = st?.wsConnected ? statusLabel(SO.status) : 'Connecting…';
      E.acctDot.hidden = !st?.wsConnected;
      E.acctDot.className = `acct-dot ${SO.status === 'idle' ? 'idle' : SO.status === 'dnd' ? 'dnd' : ''}`;
      if (E.dcUserCtls) E.dcUserCtls.hidden = false;
    } else {
      E.acctAv.textContent = '?';
      E.acctAv.style.background = 'var(--surface-3)';
      E.acctName.textContent = 'Sign in';
      E.acctSub.textContent = 'Squads, chat & voice';
      E.acctDot.hidden = true;
      if (E.dcUserCtls) E.dcUserCtls.hidden = true;
    }

    const incomingFr = SO.friends.filter(f => f.status === 'pending_incoming').length;
    let unreadCount = 0;
    for (const id of SO.unread) if (!isChannelMuted(id)) unreadCount++;
    const alertCount = incomingFr + unreadCount;
    if (E.countSquads) {
      E.countSquads.textContent = alertCount ? String(alertCount) : (u && SO.squads.length ? String(SO.squads.length) : '');
      E.countSquads.classList.toggle('alert', alertCount > 0);
    }

    const upd = st?.update;
    E.updatePill.hidden = !upd;
    if (upd) {
      E.updatePill.disabled = !!upd.installing;
      E.updatePillText.textContent = upd.installing ? (upd.progressText || 'Updating…') : `Update to v${upd.version}`;
    }

    const v = SO.voice;
    E.voiceDock.hidden = !v?.connected;
    if (v?.connected) {
      const chName = (v.channelLabel || 'Voice Call').replace(/^DM\s*·\s*/, '');
      E.voiceDockName.textContent = chName;
      E.voiceDockMeta.textContent = v.pingMs > 0 ? `${v.pingMs} ms · ${chName}` : chName;
    }
    if (E.vdMute) {
      E.vdMute.classList.toggle('active', !!v?.muted);
      E.vdMute.innerHTML = icon(v?.muted ? 'micOff' : 'mic');
    }
    if (E.vdDeafen) {
      E.vdDeafen.classList.toggle('active', !!v?.deafened);
      E.vdDeafen.innerHTML = icon(v?.deafened ? 'deafenOff' : 'headphones');
    }
  }

  async function openMicQuickMenu(anchor) {
    await loadAudioDevices();
    const s = S.state?.settings || {};
    const agc = s.voiceAutoGain !== false;
    const aec = s.voiceEchoCancellation !== false;
    const ns = s.voiceNoiseSuppression !== false;
    const curIn = s.voiceInputDevice || '';
    openMenu([
      { label: 'Echo Cancellation (WebRTC AEC3)', checked: aec, run: () => call('setVoiceQuick', { echoCancellation: !aec }).catch(err => toast(err.message, 'error')) },
      { label: 'Auto Gain Control (Discord loudness)', checked: agc, run: () => call('setVoiceQuick', { autoGain: !agc }).catch(err => toast(err.message, 'error')) },
      { label: 'AI Noise Suppression (RNNoise)', checked: ns, run: () => call('setVoiceQuick', { noiseSuppression: !ns }).catch(err => toast(err.message, 'error')) },
      '-',
      { label: 'System default microphone', checked: !curIn, run: () => call('setVoiceQuick', { inputDevice: '' }).catch(err => toast(err.message, 'error')) },
      ...SO.audioDevices.inputs.map(name => ({
        label: name, checked: curIn === name, run: () => call('setVoiceQuick', { inputDevice: name }).catch(err => toast(err.message, 'error')),
      })),
      '-',
      { label: 'Voice & Audio Settings…', icon: 'sliders', run: () => navigateTo('settings') },
    ], { anchor });
  }

  async function openOutputQuickMenu(anchor) {
    await loadAudioDevices();
    const s = S.state?.settings || {};
    const curOut = s.voiceOutputDevice || '';
    openMenu([
      { label: 'System default output', checked: !curOut, run: () => call('setVoiceQuick', { outputDevice: '' }).catch(err => toast(err.message, 'error')) },
      ...SO.audioDevices.outputs.map(name => ({
        label: name, checked: curOut === name, run: () => call('setVoiceQuick', { outputDevice: name }).catch(err => toast(err.message, 'error')),
      })),
      '-',
      { label: 'Voice & Audio Settings…', icon: 'sliders', run: () => navigateTo('settings') },
    ], { anchor });
  }

  function jumpToActiveVoice() {
    if (!SO.voice?.connected || !SO.voice.channelId) return;
    const chId = SO.voice.channelId;
    const dm = SO.dms.find(d => d.channel_id === chId);
    if (dm) {
      SO.space = 'home';
      SO.homeSection = 'dm';
      SO.activeDm = dm;
      SO.activeChannelId = dm.channel_id;
      show('squads');
      renderSquadsView();
      loadChannelMessages(dm.channel_id);
      return;
    }
    if (SO.voice.squadId) {
      SO.space = 'squad';
      SO.activeSquadId = SO.voice.squadId;
      show('squads');
      loadSquadDetail(SO.voice.squadId);
    }
  }

  E.accountChip.addEventListener('click', () => {
    if (!SO.user) return navigateTo('squads');
    openMenu([
      { label: `${SO.user.display_name} (@${SO.user.username})`, icon: 'user', disabled: true, run: () => {} },
      '-',
      { label: 'Change Profile Picture…', icon: 'camera', run: () => openProfileModal(true) },
      { label: 'Edit Profile…', icon: 'pencil', run: () => openProfileModal(false) },
      '-',
      { label: 'Online', checked: SO.status === 'online', run: () => setStatus('online') },
      { label: 'Idle', checked: SO.status === 'idle', run: () => setStatus('idle') },
      { label: 'Do Not Disturb (mutes call ring)', checked: SO.status === 'dnd', run: () => setStatus('dnd') },
      '-',
      { label: 'Friends & Direct Messages', icon: 'home', run: () => { SO.space = 'home'; SO.homeSection = 'friends'; navigateTo('squads'); renderSquadsView(); } },
      { label: 'Voice & Account Settings', icon: 'sliders', run: () => navigateTo('settings') },
      '-',
      { label: 'Sign out', icon: 'logout', danger: true, run: signOut },
    ], { anchor: E.accountChip });
  });

  function setStatus(st) {
    SO.status = st;
    store.set('status', st);
    call('setPresenceStatus', { status: st }).catch(() => {});
    renderSidebarSocial();
  }

  E.updatePill.addEventListener('click', () => {
    call('installUpdate').catch(e => toast(e.message, 'error'));
  });
  E.voiceDockJump?.addEventListener('click', jumpToActiveVoice);
  E.vdQuality?.addEventListener('click', e => openMicQuickMenu(e.currentTarget));
  E.vdMute.addEventListener('click', () => {
    call('setVoiceMute', { muted: !SO.voice.muted }).then(applyVoiceState).catch(e => toast(e.message, 'error'));
  });
  E.vdMute.addEventListener('contextmenu', e => { e.preventDefault(); openMicQuickMenu(e.currentTarget); });
  E.vdDeafen.addEventListener('click', () => {
    call('setVoiceDeafen', { deafened: !SO.voice.deafened }).then(applyVoiceState).catch(e => toast(e.message, 'error'));
  });
  E.vdDeafen.addEventListener('contextmenu', e => { e.preventDefault(); openOutputQuickMenu(e.currentTarget); });
  E.vdLeave.addEventListener('click', () => {
    call('leaveVoice').then(applyVoiceState).catch(e => toast(e.message, 'error'));
  });
  E.dcSettingsBtn?.addEventListener('click', () => navigateTo('settings'));

  async function signOut() {
    try {
      stopRinging();
      await call('authLogout');
      SO.user = null;
      SO.squads = [];
      SO.activeSquadId = null;
      SO.squadDetail = null;
      SO.squadClips = [];
      SO.dms = [];
      SO.friends = [];
      SO.blocked = [];
      SO.revealedBlockedMsgs.clear();
      SO.messages.clear();
      SO.unread.clear();
      for (const r of SO.callRinging.values()) clearTimeout(r.timer);
      SO.callRinging.clear();
      SO.callStartedAt.clear();
      SO.initialDataLoaded = false;
      renderAllSocial();
      toast('Signed out', 'info');
    } catch (e) { toast(e.message, 'error'); }
  }

  /* ============================================================
     Incoming Call Ringing Banner + Gentle WebAudio Chime
     ============================================================ */
  let ringCtx = null;
  function playRingTone() {
    if (SO.status === 'dnd') return;
    try {
      ringCtx ||= new (window.AudioContext || window.webkitAudioContext)();
      if (ringCtx.state === 'suspended') ringCtx.resume().catch(() => {});
      const t0 = ringCtx.currentTime;
      for (const [off, freq] of [[0, 523.25], [0.16, 659.25], [0.34, 783.99]]) {
        const osc = ringCtx.createOscillator();
        const gain = ringCtx.createGain();
        osc.type = 'sine';
        osc.frequency.setValueAtTime(freq, t0 + off);
        gain.gain.setValueAtTime(0.0001, t0 + off);
        gain.gain.exponentialRampToValueAtTime(0.05, t0 + off + 0.03);
        gain.gain.exponentialRampToValueAtTime(0.0001, t0 + off + 0.28);
        osc.connect(gain).connect(ringCtx.destination);
        osc.start(t0 + off);
        osc.stop(t0 + off + 0.3);
      }
    } catch {}
  }

  function isViewingIncomingCallDm(chId) {
    return S.view === 'squads' && SO.space === 'home' && SO.homeSection === 'dm' && SO.activeDm?.channel_id === chId;
  }

  async function focusIncomingCallDm(callInfo) {
    if (!callInfo?.channel_id) return;
    let dm = SO.dms.find(d => d.channel_id === callInfo.channel_id);
    if (!dm) {
      // Synthesize immediately so the caller's DM pops open with 0ms delay, then refresh from server.
      const caller = callInfo.caller || { id: '', username: 'caller', display_name: callInfo.channel_name || 'Incoming Call', avatar_color: '#e5484d', online: true };
      dm = {
        channel_id: callInfo.channel_id,
        peer: caller,
        is_group: !!callInfo.is_group,
        name: callInfo.is_group ? (callInfo.channel_name || 'Group Call') : null,
        members: SO.user ? [SO.user, caller] : [caller],
        last_message: null,
        last_message_at: Date.now(),
      };
      upsertDm(dm);
      call('listDms').then(dms => {
        if (!Array.isArray(dms)) return;
        SO.dms = dms;
        const fresh = SO.dms.find(d => d.channel_id === callInfo.channel_id);
        if (fresh && SO.activeDm?.channel_id === callInfo.channel_id) {
          SO.activeDm = fresh;
          renderAllSocial();
        }
      }).catch(() => {});
    }
    SO.space = 'home';
    SO.homeSection = 'dm';
    SO.activeDm = dm;
    SO.activeChannelId = dm.channel_id;
    SO.replyTo = SO.editingMsg = null;
    SO.unread.delete(dm.channel_id);
    show('squads');
    renderAllSocial();
    loadChannelMessages(dm.channel_id);
  }

  function startRinging(callInfo) {
    if (!callInfo || (SO.voice.connected && SO.voice.channelId === callInfo.channel_id)) return;
    stopRinging();
    SO.incomingCall = callInfo;
    SO.incomingCallAt = Date.now();
    SO.incomingCallSawParticipants = voiceParticipantsFor(callInfo.channel_id).length > 0;
    if (callInfo.channel_id) {
      SO.callStartedAt.set(callInfo.channel_id, {
        by: callInfo.caller?.display_name || callInfo.caller?.username || 'Someone',
        ts: Date.now(),
      });
    }
    // Pop straight to the caller's DM / Group Chat unless user is on Do Not Disturb (just like Discord).
    if (SO.status !== 'dnd') {
      focusIncomingCallDm(callInfo);
    }
    renderIncomingCall();
    // Native app plays ElevenLabs ringtone via Rust CallTonePlayer (works even from tray); browser preview uses WebAudio.
    if (!isNative) {
      playRingTone();
      SO.ringTimer = setInterval(playRingTone, 3200);
    }
    SO.ringStopTimer = setTimeout(() => {
      stopRinging();
      if (S.view === 'squads') renderSquadsView();
    }, 28000);
  }

  function stopRinging() {
    clearInterval(SO.ringTimer);
    clearTimeout(SO.ringStopTimer);
    SO.ringTimer = SO.ringStopTimer = 0;
    SO.incomingCall = null;
    SO.incomingCallAt = 0;
    SO.incomingCallSawParticipants = false;
    if (E.callRing) E.callRing.hidden = true;
  }

  function renderIncomingCall() {
    const box = E.callRing;
    if (!box) return;
    const c = SO.incomingCall;
    // When already looking at the caller's DM, the Discord Call Tray itself shows both avatars + Join/Decline!
    const hideFloating = !c || isViewingIncomingCallDm(c.channel_id);
    box.hidden = hideFloating;
    if (hideFloating) return;
    const caller = c.caller || {};
    const title = c.is_group ? (c.channel_name || 'Group Call') : (caller.display_name || caller.username || 'Incoming Call');
    const sub = c.is_group ? `${caller.display_name || caller.username} started a group call` : 'Incoming Call…';
    box.innerHTML = `
      <span class="call-ring-av" style="background:${avatarColor(caller.avatar_color)}">${avatarInner(title, caller.avatar_url)}</span>
      <div class="call-ring-title">${esc(title)}</div>
      <div class="call-ring-sub">${esc(sub)}</div>
      <div class="call-ring-btns">
        <div class="call-ring-act">
          <button class="call-ring-circle decline" id="ringDecline" title="Decline call" aria-label="Decline call">${icon('phoneOff')}</button>
          <span>Decline</span>
        </div>
        <div class="call-ring-act">
          <button class="call-ring-circle accept" id="ringAnswer" title="Join call" aria-label="Join call">${icon('phone')}</button>
          <span>Join Call</span>
        </div>
      </div>
    `;
    $('#ringDecline', box).addEventListener('click', () => {
      const chId = c.channel_id;
      stopRinging();
      call('declineCall', { channelId: chId }).catch(() => {});
      if (S.view === 'squads') renderSquadsView();
    });
    $('#ringAnswer', box).addEventListener('click', () => answerIncomingCall(c));
  }

  async function answerIncomingCall(info) {
    if (!info) return;
    const title = info.is_group ? (info.channel_name || 'Group Call') : (info.caller?.display_name || info.caller?.username || 'Voice Call');
    stopRinging();
    try {
      const vs = await call('joinVoice', { channelId: info.channel_id, label: info.is_group ? title : `DM · ${title}` });
      applyVoiceState(vs);
      await focusIncomingCallDm(info);
    } catch (e) { toast(e.message, 'error'); }
  }

  /* ============================================================
     Per-User Voice Volume Popover (0–300% + Local Mute)
     ============================================================ */
  let activeVolPop = null;
  function closeVolPop() {
    if (activeVolPop) { activeVolPop.remove(); activeVolPop = null; }
  }
  document.addEventListener('pointerdown', e => {
    if (activeVolPop && !e.target.closest('.vol-pop')) closeVolPop();
  });
  document.addEventListener('keydown', e => {
    if (e.key === 'Escape' && activeVolPop) { e.stopPropagation(); closeVolPop(); }
  });

  function openPeerVolumePopover(peer, anchorRect) {
    closeVolPop();
    if (!peer || peer.user_id === SO.user?.id) return;
    const livePeer = (SO.voice.peers || []).find(p => p.userId === peer.user_id);
    const saved = SO.peerVolumes.get(peer.user_id) || {
      volume: livePeer?.localVolume ?? 1,
      muted: !!livePeer?.localMuted,
    };
    const pop = h(`<div class="vol-pop">
      <div class="vol-pop-head">
        <b>${esc(peer.display_name || peer.username)}</b>
        <span class="vol-pop-val">${saved.muted ? 'Muted' : `${Math.round(saved.volume * 100)}%`}</span>
      </div>
      <input type="range" min="0" max="3" step="0.05" value="${saved.muted ? 0 : saved.volume}" aria-label="User volume">
      <div class="vol-pop-foot">
        <button class="btn${saved.muted ? ' btn-danger' : ''}" data-act="mute">${icon(saved.muted ? 'vol' : 'mute')}${saved.muted ? 'Unmute' : 'Mute for me'}</button>
        <button class="btn btn-ghost" data-act="reset">100%</button>
      </div>
    </div>`);
    document.body.append(pop);
    const left = clamp(anchorRect.right + 8, 12, innerWidth - 248);
    const top = clamp(anchorRect.top - 10, 12, innerHeight - 140);
    pop.style.left = `${left}px`;
    pop.style.top = `${top}px`;
    activeVolPop = pop;

    const slider = $('input', pop);
    const valEl = $('.vol-pop-val', pop);
    const muteBtn = $('[data-act=mute]', pop);
    const syncSlider = (vol, muted) => {
      SO.peerVolumes.set(peer.user_id, { volume: vol, muted });
      slider.value = muted ? 0 : vol;
      slider.style.setProperty('--p', `${clamp((muted ? 0 : vol) / 3, 0, 1) * 100}%`);
      valEl.textContent = muted ? 'Muted' : `${Math.round(vol * 100)}%`;
      muteBtn.className = `btn${muted ? ' btn-danger' : ''}`;
      muteBtn.innerHTML = `${icon(muted ? 'vol' : 'mute')}${muted ? 'Unmute' : 'Mute for me'}`;
    };
    syncSlider(saved.volume, saved.muted);

    slider.addEventListener('input', () => {
      const v = clamp(+slider.value, 0, 3);
      const m = v <= 0.001;
      syncSlider(m ? (saved.volume || 1) : v, m);
      call('setPeerVolume', { userId: peer.user_id, volume: v }).catch(() => {});
      call('setPeerMuted', { userId: peer.user_id, muted: m }).catch(() => {});
    });
    muteBtn.addEventListener('click', () => {
      const cur = SO.peerVolumes.get(peer.user_id) || { volume: 1, muted: false };
      const nextMuted = !cur.muted;
      syncSlider(cur.volume || 1, nextMuted);
      call('setPeerMuted', { userId: peer.user_id, muted: nextMuted }).catch(() => {});
    });
    $('[data-act=reset]', pop).addEventListener('click', () => {
      syncSlider(1, false);
      call('setPeerVolume', { userId: peer.user_id, volume: 1 }).catch(() => {});
      call('setPeerMuted', { userId: peer.user_id, muted: false }).catch(() => {});
    });
  }

  /* Discord-style right-click profile menu (Profile, Message, Call, User Volume slider, Mute, Block, Kick) */
  function openUserContextMenu(user, { at, anchor, align = 'left', squadId = null, canKick = false } = {}) {
    if (!user || !user.id || user.id === SO.user?.id) return;
    closeVolPop();
    const uid = user.id;
    const uname = user.username || user.display_name || 'user';
    const livePeer = (SO.voice.peers || []).find(p => p.userId === uid);
    const saved = SO.peerVolumes.get(uid) || {
      volume: livePeer?.localVolume ?? 1,
      muted: !!livePeer?.localMuted,
    };
    let curVol = saved.volume ?? 1;
    let curMuted = !!saved.muted;
    const blocked = isBlocked(uid);

    const volRow = h(`<div class="menu-vol">
      <div class="menu-vol-head">
        <span>User Volume</span>
        <button type="button" class="menu-vol-val" title="Click to reset to 100%"></button>
      </div>
      <input type="range" min="0" max="3" step="0.05" aria-label="User volume">
    </div>`);
    const slider = $('input', volRow);
    const valBtn = $('.menu-vol-val', volRow);
    let muteBtnEl = null;

    const syncAudioUi = (vol, muted) => {
      curVol = vol;
      curMuted = muted;
      SO.peerVolumes.set(uid, { volume: vol, muted });
      slider.value = muted ? 0 : vol;
      slider.style.setProperty('--p', `${clamp((muted ? 0 : vol) / 3, 0, 1) * 100}%`);
      valBtn.textContent = muted ? 'Muted' : `${Math.round(vol * 100)}%`;
      if (muteBtnEl) {
        const prevChk = $('.check', muteBtnEl);
        if (muted && !prevChk) muteBtnEl.insertAdjacentHTML('beforeend', icon('check', 'check'));
        else if (!muted && prevChk) prevChk.remove();
      }
    };
    syncAudioUi(curVol, curMuted);

    slider.addEventListener('input', () => {
      const v = clamp(+slider.value, 0, 3);
      const m = v <= 0.001;
      syncAudioUi(m ? (curVol || 1) : v, m);
      call('setPeerVolume', { userId: uid, volume: v }).catch(() => {});
      call('setPeerMuted', { userId: uid, muted: m }).catch(() => {});
    });
    valBtn.addEventListener('click', e => {
      e.stopPropagation();
      syncAudioUi(1, false);
      call('setPeerVolume', { userId: uid, volume: 1 }).catch(() => {});
      call('setPeerMuted', { userId: uid, muted: false }).catch(() => {});
    });

    openMenu([
      { label: 'View Profile', icon: 'user', run: () => openUserProfileModal(user, { squadId, canKick }) },
      { label: `Message @${uname}`, icon: 'chat', run: () => openDmByUsername(uname, false) },
      { label: `Voice Call @${uname}`, icon: 'phone', run: () => openDmByUsername(uname, true) },
      '-',
      {
        label: 'Mute',
        icon: 'mute',
        checked: curMuted,
        keepOpen: true,
        run: btn => {
          muteBtnEl = btn;
          const nextMuted = !curMuted;
          syncAudioUi(curVol || 1, nextMuted);
          call('setPeerMuted', { userId: uid, muted: nextMuted }).catch(() => {});
        },
      },
      { el: volRow },
      '-',
      { label: 'Start Group Chat…', icon: 'users', run: () => openNewDmOrGroupModal([uname]) },
      { label: `Copy @${uname}`, icon: 'copy', run: () => call('copyText', { text: uname }).then(() => toast('Username copied', 'success')) },
      '-',
      { label: blocked ? `Unblock @${uname}` : `Block @${uname}`, icon: 'ban', danger: !blocked, run: () => blocked ? unblockUserById(uid, uname) : blockUserWithConfirm(user) },
      ...(canKick && squadId ? [{ label: `Kick @${uname} from Server`, icon: 'logout', danger: true, run: () => kickMemberWithConfirm(squadId, user) }] : []),
    ], at ? { at } : { anchor, align });
    muteBtnEl = $('.menu .menu-item:has(svg) + .menu-vol') ? $('.menu .menu-item[role=menuitem]:nth-of-type(4)') : null;
    // Locate the Mute menu button reliably by label so slider drag updates its checkmark too.
    for (const b of $$('.menu .menu-item')) {
      if ($('span', b)?.textContent === 'Mute') { muteBtnEl = b; break; }
    }
  }

  /* ============================================================
     Auth Gate (Zero fake passwords, crisp placeholder UX)
     ============================================================ */
  function renderAuthInto(container) {
    const isReg = SO.authMode === 'register';
    const srv = serverBase();
    const hStat = SO.serverHealth;
    const dotCls = hStat === null ? '' : hStat.ok ? 'ok' : 'err';
    const srvText = hStat === null ? 'Checking LiteClip Server…'
      : hStat.ok ? `LiteClip Server online (v${hStat.version})`
      : 'Server unreachable';

    container.innerHTML = `<div class="auth-card">
      <div class="auth-head">
        ${LOGO}
        <h2>${isReg ? 'Create your LiteClip account' : 'Sign in to LiteClip'}</h2>
        <p>Add friends by @username, create group chats &amp; servers, share clips, and talk in low-RAM voice.</p>
      </div>
      <div class="auth-server">
        <span class="auth-srv-left"><span class="auth-srv-dot ${dotCls}"></span><span>${esc(srvText)}</span></span>
        <button class="auth-srv-toggle" type="button" data-act="toggleSrv">${SO.showCustomServer ? 'Hide server' : 'Custom server'}</button>
      </div>
      <form class="auth-form" autocomplete="off">
        ${SO.showCustomServer ? `<label class="auth-field"><span>Server URL</span><input class="field" name="serverUrl" type="url" value="${esc(srv)}" placeholder="https://liteclip.labeltranslator.com" spellcheck="false" autocomplete="off"></label>` : ''}
        <label class="auth-field">
          <span>Username</span>
          <input class="field" name="username" type="text" placeholder="Choose a username" maxlength="32" spellcheck="false" autocomplete="username" required>
        </label>
        ${isReg ? `<label class="auth-field">
          <span>Display name (optional)</span>
          <input class="field" name="displayName" type="text" placeholder="How friends see you" maxlength="40" spellcheck="false" autocomplete="name">
        </label>` : ''}
        <label class="auth-field">
          <span>Password</span>
          <input class="field" name="password" type="password" placeholder="${isReg ? 'At least 4 characters' : 'Enter your password'}" autocomplete="${isReg ? 'new-password' : 'current-password'}" required>
        </label>
        <p class="field-error" id="authErr" hidden></p>
        <button class="btn btn-primary" type="submit">${isReg ? 'Create account' : 'Sign in'}</button>
      </form>
      <div class="auth-switch">
        ${isReg
          ? 'Already have an account? <button type="button" data-act="switch">Sign in</button>'
          : 'New to LiteClip? <button type="button" data-act="switch">Create an account</button>'}
      </div>
    </div>`;

    const form = $('form', container);
    const errEl = $('#authErr', container);
    const submitBtn = $('button[type=submit]', form);

    $('[data-act=toggleSrv]', container).addEventListener('click', () => {
      SO.showCustomServer = !SO.showCustomServer;
      renderAuthInto(container);
    });
    $('[data-act=switch]', container).addEventListener('click', () => {
      SO.authMode = isReg ? 'login' : 'register';
      renderAuthInto(container);
    });
    form.addEventListener('submit', async e => {
      e.preventDefault();
      errEl.hidden = true;
      const fd = new FormData(form);
      const username = String(fd.get('username') || '').trim();
      const displayName = String(fd.get('displayName') || '').trim();
      const password = String(fd.get('password') || '');
      const serverUrl = String(fd.get('serverUrl') || '').trim() || undefined;
      if (username.length < 2) { errEl.textContent = 'Username must be at least 2 characters.'; errEl.hidden = false; return; }
      if (password.length < 4) { errEl.textContent = 'Password must be at least 4 characters.'; errEl.hidden = false; return; }
      submitBtn.disabled = true;
      submitBtn.textContent = isReg ? 'Creating account…' : 'Signing in…';
      try {
        const user = await call(isReg ? 'authRegister' : 'authLogin', { username, displayName, password, serverUrl });
        SO.user = user;
        renderAllSocial();
        await loadSocialData();
        toast(`Welcome, ${user.display_name || user.username}!`, 'success');
      } catch (err) {
        errEl.textContent = err.message || 'Authentication failed';
        errEl.hidden = false;
        submitBtn.disabled = false;
        submitBtn.textContent = isReg ? 'Create account' : 'Sign in';
      }
    });
  }

  async function refreshServerHealth() {
    try {
      const res = await call('serverHealth');
      SO.serverHealth = { ok: true, version: res?.version || '2.2' };
    } catch {
      SO.serverHealth = { ok: false, version: '' };
    }
    if (!SO.user && S.view === 'squads') {
      const srvLeft = $('.auth-srv-left', E.squadsAuth);
      if (srvLeft) {
        const hStat = SO.serverHealth;
        const dotCls = hStat === null ? '' : hStat.ok ? 'ok' : 'err';
        const srvText = hStat === null ? 'Checking LiteClip Server…'
          : hStat.ok ? `LiteClip Server online (v${hStat.version})`
          : 'Server unreachable';
        srvLeft.innerHTML = `<span class="auth-srv-dot ${dotCls}"></span><span>${esc(srvText)}</span>`;
      } else {
        renderSquadsView();
      }
    }
  }

  /* ============================================================
     Data Loading
     ============================================================ */
  let socialLoadPromise = null;
  async function loadSocialData() {
    if (!SO.user) return;
    if (socialLoadPromise) return socialLoadPromise;
    SO.initialDataLoaded = true;
    socialLoadPromise = (async () => {
      try {
        syncMutedChannels();
        const [sqRes, dmRes, frRes, blkRes] = await Promise.allSettled([
          call('listSquads'),
          call('listDms'),
          call('listFriends'),
          call('listBlocked'),
        ]);
        if (!SO.user) return;
        if (sqRes.status === 'fulfilled') SO.squads = sqRes.value || [];
        if (dmRes.status === 'fulfilled') SO.dms = dmRes.value || [];
        if (frRes.status === 'fulfilled') SO.friends = frRes.value || [];
        if (blkRes.status === 'fulfilled') SO.blocked = blkRes.value || [];

        if (!SO.activeSquadId || !SO.squads.some(s => s.id === SO.activeSquadId)) {
          SO.activeSquadId = SO.squads[0]?.id || null;
        }
        if (SO.space === 'squad' && !SO.activeSquadId) {
          SO.space = 'home';
        }
        if (SO.activeSquadId) {
          await loadSquadDetail(SO.activeSquadId);
        } else {
          SO.squadDetail = null;
          SO.squadClips = [];
        }
        renderAllSocial();
      } finally {
        socialLoadPromise = null;
      }
    })();
    return socialLoadPromise;
  }

  async function loadSquadDetail(squadId) {
    if (!squadId) return;
    SO.activeSquadId = squadId;
    try {
      const detail = await call('getSquad', { squadId });
      if (SO.activeSquadId !== squadId) return;
      SO.squadDetail = detail;
      if (Array.isArray(detail.voice_states)) {
        const other = (SO.voice.rooms || []).filter(r => r.squad_id !== squadId);
        SO.voice.rooms = [...other, ...detail.voice_states];
      }
      await loadSquadClips();
    } catch (e) { toast(e.message, 'error'); }
    if (S.view === 'squads') renderSquadsView();
  }

  async function loadSquadClips() {
    if (!SO.activeSquadId) return;
    try {
      const clips = await call('listSquadClips', {
        squadId: SO.activeSquadId,
        albumId: SO.activeAlbumId || undefined,
        q: SO.squadQuery.trim() || undefined,
      });
      SO.squadClips = clips || [];
    } catch (e) { toast(e.message, 'error'); }
    if (S.view === 'squads' && SO.space === 'squad' && SO.section === 'clips') renderSquadStage();
  }

  async function loadChannelMessages(channelId) {
    if (!channelId) return;
    try {
      const msgs = await call('listMessages', { channelId, limit: 80 });
      SO.messages.set(channelId, msgs || []);
    } catch (e) { toast(e.message, 'error'); }
    if (S.view === 'squads' && activeChannel() === channelId) {
      renderSquadStage(true);
    }
  }

  /* ============================================================
     Voice Participant Helpers
     ============================================================ */
  const RING_DURATION_MS = 35000;
  function clearCallRinging(channelId) {
    const prev = SO.callRinging.get(channelId);
    if (prev?.timer) clearTimeout(prev.timer);
    SO.callRinging.delete(channelId);
  }
  function startCallRinging(channelId, userIds) {
    clearCallRinging(channelId);
    const ids = new Set((userIds || []).filter(Boolean));
    if (!ids.size) return;
    const until = Date.now() + RING_DURATION_MS;
    const timer = setTimeout(() => {
      SO.callRinging.delete(channelId);
      if (S.view === 'squads' && activeChannel() === channelId) renderSquadStage(false);
    }, RING_DURATION_MS);
    SO.callRinging.set(channelId, { ids, until, timer });
  }
  function syncCallRingingFromVoice() {
    const now = Date.now();
    for (const [chId, entry] of [...SO.callRinging.entries()]) {
      if (now >= entry.until) {
        clearCallRinging(chId);
        continue;
      }
      const parts = voiceParticipantsFor(chId);
      if (parts.length === 0 && SO.incomingCall?.channel_id !== chId) {
        clearCallRinging(chId);
        continue;
      }
      for (const p of parts) entry.ids.delete(p.user_id);
      if (!entry.ids.size) clearCallRinging(chId);
    }
  }

  function voiceParticipantsFor(channelId) {
    const room = (SO.voice.rooms || []).find(r => r.channel_id === channelId);
    const list = room?.participants ? room.participants.map(p => ({ ...p })) : [];
    if (SO.voice.connected && SO.voice.channelId === channelId) {
      if (SO.user && !list.some(p => p.user_id === SO.user.id)) {
        list.unshift({
          user_id: SO.user.id,
          username: SO.user.username,
          display_name: SO.user.display_name,
          avatar_color: SO.user.avatar_color,
          avatar_url: SO.user.avatar_url || null,
          speaker_id: 0,
          muted: !!SO.voice.muted,
          deafened: !!SO.voice.deafened,
          speaking: !!SO.voice.speaking,
        });
      }
      const peerMap = new Map((SO.voice.peers || []).map(p => [p.userId, p]));
      for (const p of list) {
        if (SO.user && p.user_id === SO.user.id) {
          p.display_name = SO.user.display_name || p.display_name;
          p.avatar_color = SO.user.avatar_color || p.avatar_color;
          p.avatar_url = SO.user.avatar_url ?? p.avatar_url;
          p.speaking = !!SO.voice.speaking;
          p.muted = !!SO.voice.muted;
          p.deafened = !!SO.voice.deafened;
        } else if (peerMap.has(p.user_id)) {
          const lp = peerMap.get(p.user_id);
          if (lp.avatarUrl !== undefined) p.avatar_url = lp.avatarUrl;
          p.speaking = !!lp.speaking;
          p.muted = !!lp.muted;
          p.deafened = !!lp.deafened;
        }
      }
    }
    const myId = SO.user?.id;
    list.sort((a, b) => {
      if (a.user_id === myId) return -1;
      if (b.user_id === myId) return 1;
      const byName = collator.compare(a.display_name || a.username || '', b.display_name || b.username || '');
      return byName !== 0 ? byName : String(a.user_id).localeCompare(String(b.user_id));
    });
    return list;
  }

  function squadHasActiveVoice(squadId) {
    return (SO.voice.rooms || []).some(r => r.squad_id === squadId && r.participants?.length > 0);
  }

  function dmUnreadCount() {
    const dmIds = new Set(SO.dms.map(d => d.channel_id));
    let n = 0;
    for (const id of SO.unread) if (dmIds.has(id) && !isChannelMuted(id)) n++;
    return n;
  }

  /* ============================================================
     3-Column Squads Hub Renderers
     ============================================================ */
  function renderSquadsView() {
    const signedIn = !!SO.user;
    E.squadsAuth.hidden = signedIn;
    E.squadsWorkspace.hidden = !signedIn;
    if (!signedIn) {
      renderAuthInto(E.squadsAuth);
      return;
    }
    renderServerStrip();
    renderContextRail();
    renderSquadStage();
    renderIncomingCall();
  }

  /* Column 1: Server Strip */
  function renderServerStrip() {
    const strip = E.sqStrip;
    if (!strip) return;
    const incomingFr = SO.friends.filter(f => f.status === 'pending_incoming').length;
    const homeBadge = incomingFr + dmUnreadCount();

    strip.innerHTML = `
      <button class="sq-srv home${SO.space === 'home' ? ' active' : ''}" data-strip="home" title="Home · Friends, DMs &amp; Group Chats" aria-label="Home">
        ${icon('home')}
        ${homeBadge ? `<span class="sq-srv-badge">${homeBadge}</span>` : ''}
      </button>
      <div class="sq-strip-sep"></div>
      ${SO.squads.map(s => {
        const active = SO.space === 'squad' && SO.activeSquadId === s.id;
        const hasVc = squadHasActiveVoice(s.id);
        return `<button class="sq-srv${active ? ' active' : ''}" data-strip-sq="${esc(s.id)}" style="background:${avatarColor(s.icon_color)};color:#fff" title="${esc(s.name)} (${plural(s.member_count, 'member')})" aria-label="${esc(s.name)}">
          ${esc(initials2(s.name))}
          ${hasVc ? '<span class="sq-srv-vc" title="Active voice call"></span>' : ''}
        </button>`;
      }).join('')}
      <button class="sq-srv add" data-strip="add" title="Create or Join Server" aria-label="Create or Join Server">${icon('plus')}</button>
    `;

    strip.onclick = e => {
      const btn = e.target.closest('button');
      if (!btn) return;
      if (btn.dataset.strip === 'home') {
        SO.space = 'home';
        SO.replyTo = SO.editingMsg = null;
        renderSquadsView();
      } else if (btn.dataset.strip === 'add') {
        openMenu([
          { label: 'Create Server (Squad)…', icon: 'plus', run: openCreateSquadModal },
          { label: 'Join via Invite Code…', icon: 'link', run: openJoinSquadModal },
        ], { anchor: btn });
      } else if (btn.dataset.stripSq) {
        const id = btn.dataset.stripSq;
        SO.space = 'squad';
        SO.replyTo = SO.editingMsg = null;
        if (SO.activeSquadId !== id || !SO.squadDetail || SO.squadDetail.squad?.id !== id) {
          SO.section = 'clips';
          SO.activeAlbumId = null;
          SO.activeChannelId = null;
          loadSquadDetail(id);
        }
        renderSquadsView();
      }
    };

    strip.oncontextmenu = e => {
      const sqBtn = e.target.closest('[data-strip-sq]');
      if (!sqBtn) return;
      e.preventDefault();
      const sq = SO.squads.find(s => s.id === sqBtn.dataset.stripSq);
      if (!sq) return;
      const isOwner = SO.user && sq.owner_id === SO.user.id;
      openMenu([
        {
          label: 'Mark Server as Read', icon: 'check', run: () => {
            if (SO.squadDetail?.squad?.id === sq.id) {
              for (const c of SO.squadDetail.channels || []) SO.unread.delete(c.id);
            }
            renderAllSocial();
            toast(`Marked ${sq.name} as read`, 'info');
          },
        },
        { label: `Copy Invite Code (${sq.invite_code})`, icon: 'copy', run: () => call('copyText', { text: sq.invite_code }).then(() => toast('Invite code copied', 'success')) },
        ...(isOwner ? [{ label: 'Server Settings…', icon: 'sliders', run: () => openServerSettingsModal(sq) }] : []),
        '-',
        {
          label: 'Leave Server', icon: 'logout', danger: true, run: async () => {
            if (!await confirmDialog({ title: `Leave “${sq.name}”?`, text: 'You can rejoin later with an invite code.', confirm: 'Leave', danger: true })) return;
            try {
              await call('leaveSquad', { squadId: sq.id });
              SO.squads = SO.squads.filter(s => s.id !== sq.id);
              if (SO.activeSquadId === sq.id) { SO.activeSquadId = null; SO.squadDetail = null; SO.space = 'home'; }
              renderAllSocial();
              toast(`Left ${sq.name}`, 'info');
            } catch (err) { toast(err.message, 'error'); }
          },
        },
        ...(isOwner ? [{ label: 'Delete Server', icon: 'trash', danger: true, run: () => deleteServerWithConfirm(sq) }] : []),
      ], { at: { x: e.clientX, y: e.clientY } });
    };
  }

  /* Column 2: Context Rail (Home OR Selected Server) */
  function renderContextRail() {
    const top = E.sqRailTop;
    const rail = E.sqRailScroll;
    if (!top || !rail) return;

    if (SO.space === 'home') {
      top.innerHTML = `
        <button class="sq-find-btn" id="railFindBtn" title="Find or start a conversation (Ctrl+K)">
          <span>Find or start a conversation</span>
          <kbd>Ctrl+K</kbd>
        </button>
        <button class="icon-btn sm" id="railNewDmBtn" title="New DM or Group Chat" aria-label="New DM or Group Chat">${icon('plus')}</button>
      `;
      $('#railFindBtn', top).addEventListener('click', () => openQuickSwitcher());
      $('#railNewDmBtn', top).addEventListener('click', () => openNewDmOrGroupModal());

      const incomingFr = SO.friends.filter(f => f.status === 'pending_incoming').length;
      const onlineFr = SO.friends.filter(f => f.status === 'accepted' && f.user.online).length;

      const dmsHtml = SO.dms.length ? SO.dms.map(dm => {
        const active = SO.homeSection === 'dm' && SO.activeDm?.channel_id === dm.channel_id;
        const callParts = voiceParticipantsFor(dm.channel_id);
        const unread = !isChannelMuted(dm.channel_id) && SO.unread.has(dm.channel_id);
        const muted = isChannelMuted(dm.channel_id);
        const title = dmTitle(dm);
        const sub = callParts.length
          ? `In voice · ${callParts.length}`
          : dm.is_group
            ? `${dm.members?.length || 2} members`
            : (dm.last_message || statusLabel(userStatus(dm.peer)));
        return `<div class="sq-item dm-row${active ? ' active' : ''}${muted ? ' muted-ch' : ''}" role="button" tabindex="0" data-pick-dm="${esc(dm.channel_id)}">
          <span class="dm-av-wrap${dm.is_group ? ' grp' : ''}">
            <span class="acct-av" style="${dm.is_group ? '' : `background:${avatarColor(dm.peer?.avatar_color)}`}">
              ${dm.is_group ? icon('users') : avatarInner(title, dm.peer?.avatar_url)}
            </span>
            ${!dm.is_group ? `<span class="dm-av-dot${statusDotClass(dm.peer)}"></span>` : ''}
          </span>
          <span class="sq-item-meta">
            <span class="sq-item-name">${esc(title)}</span>
            <span class="sq-item-sub${callParts.length ? ' call' : ''}">${esc(sub)}</span>
          </span>
          ${muted ? icon('bellOff', 'sq-muted-ico') : ''}
          ${unread ? '<span class="sq-unread-dot"></span>' : ''}
          ${!dm.is_group ? `<button class="dm-close" type="button" data-close-dm="${esc(dm.channel_id)}" title="Close DM" aria-label="Close DM with ${esc(title)}">${icon('x')}</button>` : ''}
        </div>`;
      }).join('') : '<div class="sq-empty-note">Start a DM or create a Group Chat with friends.</div>';

      rail.innerHTML = `
        <div class="sq-sec">
          <button class="sq-item${SO.homeSection === 'friends' ? ' active' : ''}" data-home-nav="friends">
            ${icon('userPlus')}<span class="sq-item-name">Friends</span>
            ${incomingFr ? `<span class="sq-item-pill">${incomingFr}</span>` : (onlineFr ? `<span class="sq-item-cnt">${onlineFr} online</span>` : '')}
          </button>
        </div>
        <div class="sq-sec">
          <div class="sq-sec-head">
            <span>Direct Messages &amp; Groups</span>
            <button class="sq-sec-add" data-sq-act="newDmGroup" title="New DM or Group Chat">${icon('plus')}</button>
          </div>
          ${dmsHtml}
        </div>
      `;
      bindRailEvents(rail);
      return;
    }

    // Server (Squad) Mode
    const d = SO.squadDetail;
    const sq = d?.squad || SO.squads.find(s => s.id === SO.activeSquadId);
    if (!sq) {
      top.innerHTML = `<span class="sq-rail-title">Servers</span>`;
      rail.innerHTML = `<div class="sq-sec">
        <div class="sq-empty-note">Create a Server or join a friend's invite code to organize clips, albums, text channels, and voice rooms.</div>
        <div style="display:flex;flex-direction:column;gap:6px;padding:8px 4px">
          <button class="btn btn-primary" data-sq-act="createSquad">${icon('plus')}Create Server</button>
          <button class="btn" data-sq-act="joinSquad">${icon('link')}Join by Code</button>
        </div>
      </div>`;
      bindRailEvents(rail);
      return;
    }

    top.innerHTML = `
      <button class="sq-rail-title-btn" id="sqMenuBtn" aria-haspopup="menu">
        <span class="sq-rail-title">${esc(sq.name)}</span>
        ${icon('chevron', 'chev')}
      </button>
      <button class="icon-btn sm" id="sqInviteQuickBtn" title="Invite friends" aria-label="Invite friends">${icon('userPlus')}</button>
    `;
    $('#sqInviteQuickBtn', top).addEventListener('click', openInviteMemberModal);
    $('#sqMenuBtn', top).addEventListener('click', e => openServerMenu(sq, e.currentTarget));

    const albums = d?.albums || [];
    const textChs = (d?.channels || []).filter(c => c.kind === 'text');
    const voiceChs = (d?.channels || []).filter(c => c.kind === 'voice');

    const albumsHtml = `
      <button class="sq-item${SO.section === 'clips' && !SO.activeAlbumId ? ' active' : ''}" data-pick-album="">
        ${icon('grid')}<span class="sq-item-name">All Clips</span><span class="sq-item-cnt">${sq.clip_count || ''}</span>
      </button>
      ${albums.map(a => `
        <button class="sq-item${SO.section === 'clips' && SO.activeAlbumId === a.id ? ' active' : ''}" data-pick-album="${esc(a.id)}" data-album-name="${esc(a.name)}">
          ${icon('folder')}<span class="sq-item-name">${esc(a.name)}</span><span class="sq-item-cnt">${a.clip_count || ''}</span>
        </button>
      `).join('')}
    `;

    const textHtml = textChs.length ? textChs.map(c => {
      const active = SO.section === 'channel' && SO.activeChannelId === c.id;
      const muted = isChannelMuted(c.id);
      const unread = !muted && SO.unread.has(c.id);
      return `<button class="sq-item${active ? ' active' : ''}${muted ? ' muted-ch' : ''}" data-pick-ch="${esc(c.id)}" data-ch-name="${esc(c.name)}">
        ${icon('hash')}<span class="sq-item-name">${esc(c.name)}</span>
        ${muted ? icon('bellOff', 'sq-muted-ico') : ''}
        ${unread ? '<span class="sq-unread-dot"></span>' : ''}
      </button>`;
    }).join('') : '<div class="sq-empty-note">No text channels</div>';

    const voiceHtml = voiceChs.length ? voiceChs.map(c => {
      const joined = SO.voice.connected && SO.voice.channelId === c.id;
      const parts = voiceParticipantsFor(c.id);
      return `
        <button class="sq-item${joined ? ' voice-on' : ''}" data-join-vc="${esc(c.id)}" data-vc-name="${esc(c.name)}">
          ${icon('vol')}<span class="sq-item-name">${esc(c.name)}</span><span class="sq-item-cnt">${parts.length || ''}</span>
        </button>
        ${parts.length ? `<div class="vc-members">${parts.map(p => `
          <button class="vc-member${p.speaking ? ' speaking' : ''}" data-vc-peer="${esc(p.user_id)}" data-vc-ch="${esc(c.id)}" title="${p.user_id === SO.user?.id ? 'You' : 'Click to adjust volume or mute'}">
            <span class="vc-av" style="background:${avatarColor(p.avatar_color)}">${avatarInner(p.display_name || p.username, p.avatar_url)}</span>
            <span class="vc-member-name">${esc(p.display_name || p.username)}</span>
            ${p.deafened ? icon('deafenOff') : p.muted ? icon('micOff') : ''}
          </button>
        `).join('')}</div>` : ''}
      `;
    }).join('') : '<div class="sq-empty-note">No voice channels</div>';

    rail.innerHTML = `
      <div class="sq-sec">
        <div class="sq-sec-head"><span>Clips &amp; Albums</span><button class="sq-sec-add" data-sq-act="createAlbum" title="New album">${icon('plus')}</button></div>
        ${albumsHtml}
      </div>
      <div class="sq-sec">
        <div class="sq-sec-head"><span>Text Channels</span><button class="sq-sec-add" data-sq-act="createTextCh" title="New text channel">${icon('plus')}</button></div>
        ${textHtml}
      </div>
      <div class="sq-sec">
        <div class="sq-sec-head"><span>Voice Channels</span><button class="sq-sec-add" data-sq-act="createVoiceCh" title="New voice channel">${icon('plus')}</button></div>
        ${voiceHtml}
      </div>
    `;
    bindRailEvents(rail);
  }

  function openServerMenu(sq, anchor) {
    const isOwner = SO.user && sq.owner_id === SO.user.id;
    openMenu([
      ...(isOwner ? [{ label: 'Server Settings…', icon: 'sliders', run: () => openServerSettingsModal(sq) }] : []),
      { label: 'Invite Friend by @username…', icon: 'userPlus', run: openInviteMemberModal },
      { label: `Copy Invite Code (${sq.invite_code})`, icon: 'copy', run: () => call('copyText', { text: sq.invite_code }).then(() => toast('Invite code copied', 'success')) },
      '-',
      { label: 'Create Album…', icon: 'folder', run: openCreateAlbumModal },
      { label: 'Create Text Channel…', icon: 'hash', run: () => openCreateChannelModal('text') },
      { label: 'Create Voice Channel…', icon: 'vol', run: () => openCreateChannelModal('voice') },
      '-',
      {
        label: 'Leave Server', icon: 'logout', danger: true, run: async () => {
          if (!await confirmDialog({ title: `Leave “${sq.name}”?`, text: 'You can rejoin later with an invite code.', confirm: 'Leave', danger: true })) return;
          try {
            await call('leaveSquad', { squadId: sq.id });
            SO.activeSquadId = null;
            SO.space = 'home';
            await loadSocialData();
            toast(`Left ${sq.name}`, 'info');
          } catch (err) { toast(err.message, 'error'); }
        },
      },
      ...(isOwner ? [{ label: 'Delete Server', icon: 'trash', danger: true, run: () => deleteServerWithConfirm(sq) }] : []),
    ], { anchor });
  }

  function bindRailEvents(rail) {
    rail.onkeydown = e => {
      if ((e.key === 'Enter' || e.key === ' ') && e.target.matches('[data-pick-dm]')) {
        e.preventDefault();
        e.target.click();
      }
    };
    rail.onclick = e => {
      const closeBtn = e.target.closest('[data-close-dm]');
      if (closeBtn) {
        e.stopPropagation();
        const dm = SO.dms.find(x => x.channel_id === closeBtn.dataset.closeDm);
        if (dm) closeDmConversation(dm);
        return;
      }
      const peerBtn = e.target.closest('[data-vc-peer]');
      if (peerBtn) {
        const parts = voiceParticipantsFor(peerBtn.dataset.vcCh);
        const peer = parts.find(p => p.user_id === peerBtn.dataset.vcPeer);
        if (peer && peer.user_id !== SO.user?.id) openPeerVolumePopover(peer, peerBtn.getBoundingClientRect());
        return;
      }
      const actBtn = e.target.closest('[data-sq-act]');
      if (actBtn) {
        const a = actBtn.dataset.sqAct;
        if (a === 'createSquad') openCreateSquadModal();
        else if (a === 'joinSquad') openJoinSquadModal();
        else if (a === 'createAlbum') openCreateAlbumModal();
        else if (a === 'createTextCh') openCreateChannelModal('text');
        else if (a === 'createVoiceCh') openCreateChannelModal('voice');
        else if (a === 'newDmGroup') openNewDmOrGroupModal();
        return;
      }
      const homeNav = e.target.closest('[data-home-nav]');
      if (homeNav) {
        SO.homeSection = 'friends';
        SO.replyTo = SO.editingMsg = null;
        renderSquadsView();
        return;
      }
      const dmBtn = e.target.closest('[data-pick-dm]');
      if (dmBtn) {
        const dm = SO.dms.find(x => x.channel_id === dmBtn.dataset.pickDm);
        if (!dm) return;
        SO.space = 'home';
        SO.homeSection = 'dm';
        SO.activeDm = dm;
        SO.activeChannelId = dm.channel_id;
        SO.replyTo = SO.editingMsg = null;
        SO.chatSearch = '';
        SO.chatSearchResults = null;
        SO.showPins = false;
        SO.unread.delete(dm.channel_id);
        renderAllSocial();
        loadChannelMessages(dm.channel_id);
        return;
      }
      const albBtn = e.target.closest('[data-pick-album]');
      if (albBtn) {
        SO.section = 'clips';
        SO.activeAlbumId = albBtn.dataset.pickAlbum || null;
        SO.activeChannelId = null;
        SO.replyTo = SO.editingMsg = null;
        renderContextRail();
        loadSquadClips();
        return;
      }
      const chBtn = e.target.closest('[data-pick-ch]');
      if (chBtn) {
        SO.section = 'channel';
        SO.activeChannelId = chBtn.dataset.pickCh;
        SO.replyTo = SO.editingMsg = null;
        SO.chatSearch = '';
        SO.chatSearchResults = null;
        SO.showPins = false;
        SO.unread.delete(SO.activeChannelId);
        renderAllSocial();
        loadChannelMessages(SO.activeChannelId);
        return;
      }
      const vcBtn = e.target.closest('[data-join-vc]');
      if (vcBtn) {
        const chId = vcBtn.dataset.joinVc;
        const chName = vcBtn.dataset.vcName || 'Voice';
        if (SO.voice.connected && SO.voice.channelId === chId) {
          call('leaveVoice').then(applyVoiceState).catch(err => toast(err.message, 'error'));
        } else {
          call('joinVoice', { channelId: chId, label: chName, squadId: SO.activeSquadId })
            .then(applyVoiceState)
            .catch(err => toast(err.message, 'error'));
        }
      }
    };

    rail.oncontextmenu = e => {
      const peerBtn = e.target.closest('[data-vc-peer]');
      if (peerBtn) {
        e.preventDefault();
        const parts = voiceParticipantsFor(peerBtn.dataset.vcCh);
        const peer = parts.find(p => p.user_id === peerBtn.dataset.vcPeer);
        if (peer && peer.user_id !== SO.user?.id) {
          const u = findKnownUserById(peer.user_id, {
            id: peer.user_id, username: peer.username, display_name: peer.display_name,
            avatar_color: peer.avatar_color, avatar_url: peer.avatar_url, online: true,
          });
          openUserContextMenu(u, { at: { x: e.clientX, y: e.clientY }, squadId: SO.activeSquadId });
        }
        return;
      }
      const dmBtn = e.target.closest('[data-pick-dm]');
      if (dmBtn) {
        e.preventDefault();
        const dm = SO.dms.find(x => x.channel_id === dmBtn.dataset.pickDm);
        if (!dm) return;
        const inCall = SO.voice.connected && SO.voice.channelId === dm.channel_id;
        const muted = isChannelMuted(dm.channel_id);
        const peerBlocked = !dm.is_group && dm.peer && isBlocked(dm.peer.id);
        const items = [
          {
            label: inCall ? 'Leave Call' : 'Start / Join Voice Call',
            icon: inCall ? 'phoneOff' : 'phone',
            run: () => {
              if (inCall) call('leaveVoice').then(applyVoiceState).catch(err => toast(err.message, 'error'));
              else call('joinVoice', { channelId: dm.channel_id, label: dm.is_group ? dmTitle(dm) : `DM · ${dmTitle(dm)}` }).then(applyVoiceState).catch(err => toast(err.message, 'error'));
            },
          },
          ...(!dm.is_group && dm.peer ? [
            { label: 'View Profile', icon: 'user', run: () => openUserProfileModal(dm.peer) },
            { label: `Copy @${dm.peer.username}`, icon: 'copy', run: () => call('copyText', { text: dm.peer.username }).then(() => toast('Username copied', 'success')) },
          ] : []),
          ...(SO.unread.has(dm.channel_id) ? [{ label: 'Mark as Read', icon: 'check', run: () => { SO.unread.delete(dm.channel_id); renderAllSocial(); } }] : []),
          { label: muted ? 'Unmute Notifications' : 'Mute Notifications', icon: 'bellOff', run: () => toggleChannelMute(dm.channel_id, dmTitle(dm)) },
        ];
        if (dm.is_group) {
          items.push(
            '-',
            { label: 'Rename Group…', icon: 'pencil', run: () => openRenameGroupModal(dm) },
            { label: 'Add Friend to Group…', icon: 'userPlus', run: () => openAddGroupMemberModal(dm) },
            '-',
            { label: 'Leave Group', icon: 'logout', danger: true, run: () => leaveGroup(dm) },
          );
        } else {
          items.push(
            '-',
            { label: 'Close DM', icon: 'x', run: () => closeDmConversation(dm) },
            ...(dm.peer ? [{
              label: peerBlocked ? `Unblock @${dm.peer.username}` : `Block @${dm.peer.username}`,
              icon: 'ban',
              danger: !peerBlocked,
              run: () => peerBlocked ? unblockUserById(dm.peer.id, dm.peer.username) : blockUserWithConfirm(dm.peer),
            }] : []),
          );
        }
        openMenu(items, { at: { x: e.clientX, y: e.clientY } });
        return;
      }
      const chBtn = e.target.closest('[data-pick-ch],[data-join-vc]');
      if (chBtn && SO.activeSquadId) {
        e.preventDefault();
        const chId = chBtn.dataset.pickCh || chBtn.dataset.joinVc;
        const chName = chBtn.dataset.chName || chBtn.dataset.vcName || 'channel';
        const isText = !!chBtn.dataset.pickCh;
        const muted = isChannelMuted(chId);
        openMenu([
          ...(isText && SO.unread.has(chId) ? [{ label: 'Mark as Read', icon: 'check', run: () => { SO.unread.delete(chId); renderAllSocial(); } }] : []),
          ...(isText ? [{ label: muted ? 'Unmute Channel' : 'Mute Channel', icon: 'bellOff', run: () => toggleChannelMute(chId, `#${chName}`) }, '-'] : []),
          { label: 'Rename Channel…', icon: 'pencil', run: () => openRenameChannelModal(chId, chName) },
          {
            label: 'Delete Channel', icon: 'trash', danger: true, run: async () => {
              if (!await confirmDialog({ title: `Delete “${chName}”?`, text: 'Messages in this channel will be removed.', confirm: 'Delete', danger: true })) return;
              try {
                await call('deleteChannel', { squadId: SO.activeSquadId, channelId: chId });
                if (SO.activeChannelId === chId) { SO.section = 'clips'; SO.activeChannelId = null; }
                await loadSquadDetail(SO.activeSquadId);
                toast('Channel deleted', 'info');
              } catch (err) { toast(err.message, 'error'); }
            },
          },
        ], { at: { x: e.clientX, y: e.clientY } });
        return;
      }
      const albBtn = e.target.closest('[data-pick-album]');
      if (albBtn && albBtn.dataset.pickAlbum) {
        e.preventDefault();
        const albId = albBtn.dataset.pickAlbum;
        const albName = albBtn.dataset.albumName || 'this album';
        openMenu([
          {
            label: 'Delete Album', icon: 'trash', danger: true, run: async () => {
              if (!await confirmDialog({ title: 'Delete album?', text: `Delete “${albName}”? Clips remain in All Clips.`, confirm: 'Delete', danger: true })) return;
              try {
                await call('deleteAlbum', { albumId: albId });
                if (SO.activeAlbumId === albId) SO.activeAlbumId = null;
                await loadSquadDetail(SO.activeSquadId);
                toast('Album deleted', 'success');
              } catch (err) { toast(err.message, 'error'); }
            },
          },
        ], { at: { x: e.clientX, y: e.clientY } });
      }
    };
  }

  /* ============================================================
     Column 3: Main Stage Router
     ============================================================ */
  function renderSquadStage(scrollBottom = false) {
    const stage = E.sqStage;
    if (!stage) return;
    stage.classList.remove('in-call');
    if (SO.space === 'home') {
      if (SO.homeSection === 'dm' && SO.activeDm) {
        renderChatStage(stage, scrollBottom, true);
      } else {
        renderFriendsStage(stage);
      }
      return;
    }
    if (SO.section === 'channel') {
      renderChatStage(stage, scrollBottom, false);
      return;
    }
    renderClipsStage(stage);
  }

  /* ============================================================
     Friends Stage (Online / All / Pending / Add Friend tabs)
     ============================================================ */
  function renderFriendSearchResultsHtml(query, searching = false) {
    const q = String(query || '').trim().replace(/^@/, '');
    if (!q) return '';
    if (searching) return `<section class="set-group"><h2>Searching…</h2></section>`;
    if (!SO.searchUsers.length) {
      return `<section class="set-group"><h2>Matching accounts</h2><div class="set-card"><div class="friend-row"><div class="friend-info"><b>No user found for “${esc(q)}”</b><span>Ask your friend for their exact @username on LiteClip.</span></div></div></div></section>`;
    }
    return `<section class="set-group"><h2>Matching accounts</h2><div class="set-card">
      ${SO.searchUsers.map(u => {
        const existing = SO.friends.find(f => f.user.id === u.id);
        let actionHtml = `<button class="btn btn-primary" data-fr-add="${esc(u.username)}">${icon('userPlus')}Add friend</button>`;
        if (isBlocked(u.id)) {
          actionHtml = `<button class="btn" data-fr-unblock="${esc(u.id)}" data-fr-uname="${esc(u.username)}">${icon('ban')}Unblock</button>`;
        } else if (existing?.status === 'accepted') {
          actionHtml = `<button class="btn" data-fr-dm="${esc(u.username)}">${icon('chat')}Message</button><button class="btn" data-fr-call="${esc(u.username)}">${icon('phone')}Call</button>`;
        } else if (existing?.status === 'pending_incoming') {
          actionHtml = `<button class="btn btn-success" data-fr-accept="${esc(u.id)}">${icon('check')}Accept</button>`;
        } else if (existing?.status === 'pending_outgoing') {
          actionHtml = `<span class="muted" style="font-size:12px">Request sent</span>`;
        }
        return `<div class="friend-row">
          <span class="acct-av" style="background:${avatarColor(u.avatar_color)}">${avatarInner(u.display_name || u.username, u.avatar_url)}</span>
          <div class="friend-info"><b>${esc(u.display_name || u.username)}</b><span>@${esc(u.username)}</span></div>
          <div class="friend-actions">${actionHtml}</div>
        </div>`;
      }).join('')}
    </div></section>`;
  }

  function renderFriendsStage(stage) {
    const accepted = SO.friends.filter(f => f.status === 'accepted');
    const online = accepted.filter(f => f.user.online);
    const incoming = SO.friends.filter(f => f.status === 'pending_incoming');
    const outgoing = SO.friends.filter(f => f.status === 'pending_outgoing');
    const pendingTotal = incoming.length + outgoing.length;
    const blocked = SO.blocked || [];

    let bodyHtml = '';
    if (SO.friendsTab === 'add') {
      bodyHtml = `
        <div class="set-card fr-add-card">
          <div style="font-size:15px;font-weight:650">Add a friend by @username</div>
          <div style="font-size:12.5px;color:var(--text-2)">Friends can message you, create group chats, share clips, and hop into voice calls instantly.</div>
          <form class="fr-add-row" id="frAddForm">
            <input class="field" id="frAddInput" type="search" value="${esc(SO.friendSearchText)}" placeholder="Enter @username or display name…" spellcheck="false" autocomplete="off" autofocus>
            <button class="btn btn-primary" id="frAddSubmit" type="submit">${icon('userPlus')}Send Request</button>
          </form>
        </div>
        <div id="frSearchResults">${renderFriendSearchResultsHtml(SO.friendSearchText, false)}</div>
      `;
    } else if (SO.friendsTab === 'blocked') {
      if (blocked.length) {
        bodyHtml = `<section class="set-group"><h2>Blocked — ${blocked.length}</h2><div class="set-card">
          ${blocked.map(u => `
            <div class="friend-row">
              <span class="acct-av" style="background:${avatarColor(u.avatar_color)}">${avatarInner(u.display_name || u.username, u.avatar_url)}</span>
              <div class="friend-info">
                <b>${esc(u.display_name || u.username)}</b>
                <span>@${esc(u.username)} · Blocked</span>
              </div>
              <div class="friend-actions">
                <button class="btn" data-fr-unblock="${esc(u.id)}" data-fr-uname="${esc(u.username)}">${icon('ban')}Unblock</button>
              </div>
            </div>
          `).join('')}
        </div></section>`;
      } else {
        bodyHtml = `<div class="empty"><div class="empty-mark">${icon('ban')}</div><h2>No blocked users</h2><p>Users you block can’t message you, ring you, or send friend requests.</p></div>`;
      }
    } else if (SO.friendsTab === 'pending') {
      if (incoming.length) {
        bodyHtml += `<section class="set-group"><h2>Incoming requests — ${incoming.length}</h2><div class="set-card">
          ${incoming.map(f => `
            <div class="friend-row">
              <span class="acct-av" style="background:${avatarColor(f.user.avatar_color)}">${avatarInner(f.user.display_name || f.user.username, f.user.avatar_url)}</span>
              <div class="friend-info"><b>${esc(f.user.display_name || f.user.username)}</b><span>@${esc(f.user.username)} · Incoming friend request</span></div>
              <div class="friend-actions">
                <button class="btn btn-success" data-fr-accept="${esc(f.user.id)}">${icon('check')}Accept</button>
                <button class="btn btn-ghost" data-fr-remove="${esc(f.user.id)}">Decline</button>
              </div>
            </div>
          `).join('')}
        </div></section>`;
      }
      if (outgoing.length) {
        bodyHtml += `<section class="set-group"><h2>Sent requests — ${outgoing.length}</h2><div class="set-card">
          ${outgoing.map(f => `
            <div class="friend-row">
              <span class="acct-av" style="background:${avatarColor(f.user.avatar_color)}">${avatarInner(f.user.display_name || f.user.username, f.user.avatar_url)}</span>
              <div class="friend-info"><b>${esc(f.user.display_name || f.user.username)}</b><span>@${esc(f.user.username)} · Pending</span></div>
              <div class="friend-actions"><button class="btn btn-ghost" data-fr-remove="${esc(f.user.id)}">Cancel</button></div>
            </div>
          `).join('')}
        </div></section>`;
      }
      if (!pendingTotal) {
        bodyHtml = `<div class="empty"><div class="empty-mark">${icon('userPlus')}</div><h2>No pending requests</h2><p>Incoming and outgoing friend requests show up right here.</p></div>`;
      }
    } else {
      const list = SO.friendsTab === 'online' ? online : accepted;
      if (list.length) {
        bodyHtml = `<section class="set-group"><h2>${SO.friendsTab === 'online' ? 'Online' : 'All Friends'} — ${list.length}</h2><div class="set-card">
          ${list.map(f => `
            <div class="friend-row">
              <button type="button" class="dm-av-wrap" data-fr-prof="${esc(f.user.id)}" title="View profile" style="padding:0">
                <span class="acct-av" style="background:${avatarColor(f.user.avatar_color)}">${avatarInner(f.user.display_name || f.user.username, f.user.avatar_url)}</span>
                <span class="dm-av-dot${statusDotClass(f.user)}"></span>
              </button>
              <div class="friend-info" data-fr-prof="${esc(f.user.id)}" style="cursor:pointer">
                <b>${esc(f.user.display_name || f.user.username)}</b>
                <span>@${esc(f.user.username)} · ${esc(statusLabel(userStatus(f.user)))}</span>
              </div>
              <div class="friend-actions">
                <button class="btn" data-fr-dm="${esc(f.user.username)}">${icon('chat')}Message</button>
                <button class="btn" data-fr-call="${esc(f.user.username)}">${icon('phone')}Call</button>
                <button class="icon-btn sm" data-fr-more="${esc(f.user.id)}" data-fr-uname="${esc(f.user.username)}" title="More options" aria-label="More options">${icon('more')}</button>
              </div>
            </div>
          `).join('')}
        </div></section>`;
      } else {
        bodyHtml = `<div class="empty">
          <div class="empty-mark">${icon('users')}</div>
          <h2>${SO.friendsTab === 'online' ? 'No friends online right now' : 'No friends added yet'}</h2>
          <p>${SO.friendsTab === 'online' && accepted.length ? 'Check the All tab or start a group chat with your friends.' : 'Add friends by @username to message, call, and share clips.'}</p>
          <div class="empty-actions"><button class="btn btn-primary" data-fr-go-add="1">${icon('userPlus')}Add Friend</button></div>
        </div>`;
      }
    }

    stage.innerHTML = `
      <header class="topbar">
        <h1 class="page-title">${icon('userPlus')}<span>Friends</span></h1>
        <div class="fr-tabs" role="tablist">
          <button class="fr-tab${SO.friendsTab === 'online' ? ' active' : ''}" data-fr-tab="online">Online${online.length ? ` (${online.length})` : ''}</button>
          <button class="fr-tab${SO.friendsTab === 'all' ? ' active' : ''}" data-fr-tab="all">All${accepted.length ? ` (${accepted.length})` : ''}</button>
          <button class="fr-tab${SO.friendsTab === 'pending' ? ' active' : ''}" data-fr-tab="pending">Pending${incoming.length ? ` <span class="sq-item-pill">${incoming.length}</span>` : pendingTotal ? ` (${pendingTotal})` : ''}</button>
          <button class="fr-tab${SO.friendsTab === 'blocked' ? ' active' : ''}" data-fr-tab="blocked">Blocked${blocked.length ? ` (${blocked.length})` : ''}</button>
          <button class="fr-tab add${SO.friendsTab === 'add' ? ' active' : ''}" data-fr-tab="add">${icon('userPlus')}Add Friend</button>
        </div>
        <span style="flex:1"></span>
        <button class="btn" id="frNewGroupBtn">${icon('users')}New Group</button>
        <button class="icon-btn" id="frRefreshBtn" title="Refresh">${icon('refresh')}</button>
      </header>
      <div class="scroller">
        <div class="friends-body" id="frStageBody">${bodyHtml}</div>
      </div>
    `;

    for (const tab of $$('[data-fr-tab]', stage)) {
      tab.addEventListener('click', () => { SO.friendsTab = tab.dataset.frTab; renderFriendsStage(stage); });
    }
    $('#frNewGroupBtn', stage)?.addEventListener('click', () => openNewDmOrGroupModal());
    $('#frRefreshBtn', stage)?.addEventListener('click', loadSocialData);

    const addInp = $('#frAddInput', stage);
    const resultsBox = $('#frSearchResults', stage);
    addInp?.addEventListener('input', () => {
      SO.friendSearchText = addInp.value;
      const q = addInp.value.trim().replace(/^@/, '');
      clearTimeout(SO.friendSearchTimer);
      const reqId = ++SO.friendSearchReq;
      if (!q) {
        SO.searchUsers = [];
        if (resultsBox) resultsBox.innerHTML = '';
        return;
      }
      if (resultsBox) resultsBox.innerHTML = renderFriendSearchResultsHtml(q, true);
      SO.friendSearchTimer = setTimeout(async () => {
        try {
          const res = await call('searchUsers', { query: q });
          if (reqId !== SO.friendSearchReq) return;
          SO.searchUsers = (res || []).filter(u => u.id !== SO.user?.id);
          const box = $('#frSearchResults', stage);
          if (box) box.innerHTML = renderFriendSearchResultsHtml(q, false);
        } catch (err) {
          if (reqId !== SO.friendSearchReq) return;
          toast(err.message, 'error');
        }
      }, 200);
    });
    $('#frAddForm', stage)?.addEventListener('submit', async e => {
      e.preventDefault();
      clearTimeout(SO.friendSearchTimer);
      SO.friendSearchReq++;
      const u = (addInp?.value || '').trim().replace(/^@/, '');
      if (!u) { toast('Enter a username first', 'error'); return; }
      const subBtn = $('#frAddSubmit', stage);
      if (subBtn) subBtn.disabled = true;
      try {
        const entry = await call('sendFriendRequest', { username: u });
        upsertFriend(entry);
        SO.friendSearchText = '';
        SO.searchUsers = [];
        SO.friendsTab = entry.status === 'accepted' ? 'all' : 'pending';
        renderAllSocial();
        toast(entry.status === 'accepted' ? `You and @${entry.user.username} are now friends!` : `Friend request sent to @${entry.user.username}`, 'success');
      } catch (err) {
        if (subBtn) subBtn.disabled = false;
        toast(err.message, 'error');
      }
    });

    $('#frStageBody', stage)?.addEventListener('click', async e => {
      if (e.target.closest('[data-fr-go-add]')) { SO.friendsTab = 'add'; renderFriendsStage(stage); return; }
      const addBtn = e.target.closest('[data-fr-add]');
      if (addBtn) {
        addBtn.disabled = true;
        try {
          const entry = await call('sendFriendRequest', { username: addBtn.dataset.frAdd });
          upsertFriend(entry);
          SO.friendSearchText = '';
          SO.searchUsers = [];
          SO.friendsTab = entry.status === 'accepted' ? 'all' : 'pending';
          renderAllSocial();
          toast(entry.status === 'accepted' ? `You and @${entry.user.username} are now friends!` : `Friend request sent to @${entry.user.username}`, 'success');
        } catch (err) {
          addBtn.disabled = false;
          toast(err.message, 'error');
        }
        return;
      }
      const accBtn = e.target.closest('[data-fr-accept]');
      if (accBtn) {
        try {
          const entry = await call('acceptFriend', { userId: accBtn.dataset.frAccept });
          upsertFriend(entry);
          renderAllSocial();
          toast('Friend request accepted', 'success');
        } catch (err) { toast(err.message, 'error'); }
        return;
      }
      const rmBtn = e.target.closest('[data-fr-remove]');
      if (rmBtn) {
        try {
          await call('removeFriend', { userId: rmBtn.dataset.frRemove });
          SO.friends = SO.friends.filter(f => f.user.id !== rmBtn.dataset.frRemove);
          renderAllSocial();
        } catch (err) { toast(err.message, 'error'); }
        return;
      }
      const profBtn = e.target.closest('[data-fr-prof]');
      if (profBtn) {
        const u = findKnownUserById(profBtn.dataset.frProf);
        if (u) openUserProfileModal(u);
        return;
      }
      const unblkBtn = e.target.closest('[data-fr-unblock]');
      if (unblkBtn) return unblockUserById(unblkBtn.dataset.frUnblock, unblkBtn.dataset.frUname);
      const dmBtn = e.target.closest('[data-fr-dm]');
      if (dmBtn) return openDmByUsername(dmBtn.dataset.frDm, false);
      const callBtn = e.target.closest('[data-fr-call]');
      if (callBtn) return openDmByUsername(callBtn.dataset.frCall, true);
      const moreBtn = e.target.closest('[data-fr-more]');
      if (moreBtn) {
        const uid = moreBtn.dataset.frMore, uname = moreBtn.dataset.frUname;
        const u = findKnownUserById(uid, { id: uid, username: uname, display_name: uname });
        openMenu([
          { label: 'View Profile', icon: 'user', run: () => u && openUserProfileModal(u) },
          { label: 'Start Group Chat with friend…', icon: 'users', run: () => openNewDmOrGroupModal([uname]) },
          { label: `Copy @${uname}`, icon: 'copy', run: () => call('copyText', { text: uname }).then(() => toast('Username copied', 'success')) },
          '-',
          {
            label: 'Remove Friend', icon: 'trash', danger: true, run: async () => {
              try {
                await call('removeFriend', { userId: uid });
                SO.friends = SO.friends.filter(f => f.user.id !== uid);
                renderAllSocial();
                toast(`Removed @${uname}`, 'info');
              } catch (err) { toast(err.message, 'error'); }
            },
          },
          { label: `Block @${uname}`, icon: 'ban', danger: true, run: () => u && blockUserWithConfirm(u) },
        ], { anchor: moreBtn, align: 'right' });
      }
    });
  }

  /* ============================================================
     Server Clips & Albums Stage (1:1 LiteClip Studio Grid)
     ============================================================ */
  function renderClipsStage(stage) {
    const d = SO.squadDetail;
    const sq = d?.squad;
    if (!sq) {
      stage.innerHTML = `<div class="empty">
        <div class="empty-mark">${icon('users')}</div>
        <h2>Your Squad hub</h2>
        <p>Create a Server or join a friend's invite code to organize clips into albums, chat, and talk in low-RAM voice.</p>
        <div class="empty-actions">
          <button class="btn btn-primary" data-a="create">${icon('plus')}Create Server</button>
          <button class="btn" data-a="join">${icon('link')}Join by Code</button>
        </div>
      </div>`;
      $('[data-a=create]', stage)?.addEventListener('click', openCreateSquadModal);
      $('[data-a=join]', stage)?.addEventListener('click', openJoinSquadModal);
      return;
    }

    const activeAlb = SO.activeAlbumId ? (d.albums || []).find(a => a.id === SO.activeAlbumId) : null;
    const title = activeAlb ? activeAlb.name : 'All Clips';
    const clips = SO.squadClips || [];

    stage.innerHTML = `
      <header class="topbar">
        <h1 class="page-title"><span>${esc(title)}</span><span class="page-count">${clips.length || ''}</span></h1>
        <label class="search">
          ${icon('search')}
          <input id="sqClipSearch" type="search" value="${esc(SO.squadQuery)}" placeholder="Search squad clips" spellcheck="false" autocomplete="off">
          <button class="icon-btn sm search-clear" id="sqClipSearchClear" aria-label="Clear search">${icon('x')}</button>
        </label>
        <button class="btn btn-ghost" id="sqInviteTopBtn">${icon('userPlus')}Invite</button>
        <button class="icon-btn" id="sqRefreshTopBtn" title="Refresh">${icon('refresh')}</button>
        <button class="btn btn-primary" id="sqPostClipTopBtn">${icon('plus')}Post clip</button>
      </header>
      <div class="scroller" id="sqClipsScroller">
        ${clips.length ? `<div class="grid" id="sqClipsGrid">${clips.map(buildSquadClipCardHtml).join('')}</div>`
          : `<div class="empty">
              <div class="empty-mark">${icon('film')}</div>
              <h2>No clips in ${esc(title)} yet</h2>
              <p>Post any clip from your local library here so your squad can watch, react, and comment.</p>
              <div class="empty-actions"><button class="btn btn-primary" id="sqEmptyPostBtn">${icon('plus')}Post a local clip</button></div>
            </div>`}
      </div>
    `;

    const searchIn = $('#sqClipSearch', stage);
    let sqSearchTimer = 0;
    searchIn?.addEventListener('input', () => {
      SO.squadQuery = searchIn.value;
      clearTimeout(sqSearchTimer);
      sqSearchTimer = setTimeout(loadSquadClips, 200);
    });
    $('#sqClipSearchClear', stage)?.addEventListener('click', () => { SO.squadQuery = ''; loadSquadClips(); });
    $('#sqInviteTopBtn', stage)?.addEventListener('click', openInviteMemberModal);
    $('#sqRefreshTopBtn', stage)?.addEventListener('click', () => loadSquadDetail(SO.activeSquadId));
    $('#sqPostClipTopBtn', stage)?.addEventListener('click', openPickLocalClipModal);
    $('#sqEmptyPostBtn', stage)?.addEventListener('click', openPickLocalClipModal);

    const grid = $('#sqClipsGrid', stage);
    if (grid) {
      grid.addEventListener('click', async e => {
        const rbtn = e.target.closest('.react-pill');
        if (rbtn) {
          e.stopPropagation();
          try {
            const updated = await call('toggleReaction', { clipId: rbtn.dataset.cid, emoji: rbtn.dataset.emoji });
            const c = SO.squadClips.find(x => x.id === rbtn.dataset.cid);
            if (c) c.reactions = updated;
            renderClipsStage(stage);
          } catch (err) { toast(err.message, 'error'); }
          return;
        }
        const card = e.target.closest('.card[data-sq-clip]');
        if (card) {
          const clip = SO.squadClips.find(x => x.id === card.dataset.sqClip);
          if (clip) openSquadClipViewer(clip);
        }
      });
    }
  }

  function buildSquadClipCardHtml(c) {
    const meta = [c.uploader_name, c.game, fmtDate(c.created_at)].filter(Boolean).join(' · ');
    const reacts = REACTIONS.map(([key, em]) => {
      const found = (c.reactions || []).find(r => r.emoji === key);
      const cnt = found?.count || 0;
      return `<button class="react-pill${found?.reacted_by_me ? ' on' : ''}" data-cid="${esc(c.id)}" data-emoji="${key}">${em}${cnt ? ` ${cnt}` : ''}</button>`;
    }).join('');
    return `<article class="card" tabindex="0" data-sq-clip="${esc(c.id)}">
      <div class="thumb">
        ${c.thumb_url ? `<img class="ok" src="${esc(c.thumb_url)}" alt="" loading="lazy" decoding="async" draggable="false">` : `<div class="ph">${icon('film')}</div>`}
        ${c.height ? `<span class="badge res">${c.height}p</span>` : ''}
        ${c.duration ? `<span class="badge dur">${fmtDur(c.duration)}</span>` : ''}
      </div>
      <div class="card-body">
        <div class="card-title"><span title="${esc(c.title)}">${esc(c.title)}</span></div>
        <div class="card-meta">${esc(meta)}${c.comment_count ? ` · ${plural(c.comment_count, 'comment')}` : ''}</div>
        <div class="react-row">${reacts}</div>
      </div>
    </article>`;
  }

  /* ============================================================
     Rich Chat Stage (DMs, Group Chats with Live Call Strip, Server Text)
     ============================================================ */
  function renderChatStage(stage, scrollBottom, isDm) {
    const dm = isDm ? SO.activeDm : null;
    const chId = isDm ? dm?.channel_id : SO.activeChannelId;
    const ch = !isDm ? (SO.squadDetail?.channels || []).find(c => c.id === chId) : null;
    const isGroup = !!(isDm && dm?.is_group);
    const title = isDm ? dmTitle(dm) : (ch?.name || 'Channel');
    const msgs = SO.messages.get(chId) || [];
    const callParts = isDm ? voiceParticipantsFor(chId) : [];
    const inThisCall = isDm && SO.voice.connected && SO.voice.channelId === chId;
    const isIncomingHere = isDm && !inThisCall && SO.incomingCall?.channel_id === chId;
    const effectiveCallParts = (isIncomingHere && callParts.length === 0 && SO.incomingCall?.caller)
      ? [{
          user_id: SO.incomingCall.caller.id,
          username: SO.incomingCall.caller.username,
          display_name: SO.incomingCall.caller.display_name,
          avatar_color: SO.incomingCall.caller.avatar_color,
          avatar_url: SO.incomingCall.caller.avatar_url || null,
          speaking: false, muted: false, deafened: false,
        }]
      : callParts;
    const callActive = isDm && (effectiveCallParts.length > 0 || isIncomingHere);
    stage.classList.toggle('in-call', callActive);

    // 1:1 Discord Black Call Tray right under merged topbar (with LiteClip quick clip & audio boost)
    const joinedIds = new Set(effectiveCallParts.map(p => p.user_id));
    const ringEntry = isDm ? SO.callRinging.get(chId) : null;
    const ringActive = !!(ringEntry && Date.now() < ringEntry.until);
    let ringingPeers = [];
    if (isDm && inThisCall && ringActive) {
      ringingPeers = (isGroup ? (dm.members || []) : (dm?.peer ? [dm.peer] : []))
        .filter(u => u && u.id !== SO.user?.id && !joinedIds.has(u.id) && ringEntry.ids.has(u.id) && u.online);
    } else if (isIncomingHere) {
      const candidates = [];
      if (SO.user && !joinedIds.has(SO.user.id)) candidates.push(SO.user);
      if (isGroup && ringActive) {
        for (const u of (dm.members || [])) {
          if (u && u.id !== SO.user?.id && !joinedIds.has(u.id) && ringEntry.ids.has(u.id) && u.online) candidates.push(u);
        }
      }
      ringingPeers = candidates;
    }
    const callStagePeers = [
      ...effectiveCallParts.map(p => ({ ...p, ringing: false })),
      ...ringingPeers.map(u => ({
        user_id: u.id, username: u.username, display_name: u.display_name,
        avatar_color: u.avatar_color, avatar_url: u.avatar_url || null,
        ringing: true, speaking: false, muted: false, deafened: false,
      })),
    ];
    const pingVal = SO.voice.pingMs || 0;
    const callStageHtml = callActive ? `
      <div class="call-stage" id="callStage">
        <div class="call-stage-peers">
          ${callStagePeers.map(p => {
            const pName = p.display_name || p.username;
            const volSaved = SO.peerVolumes.get(p.user_id);
            const volHint = p.ringing ? '' : p.user_id === SO.user?.id ? 'You' : (volSaved?.muted ? 'Muted for you' : volSaved && Math.round(volSaved.volume * 100) !== 100 ? `Volume: ${Math.round(volSaved.volume * 100)}%` : 'Click to adjust volume');
            return `<button class="call-peer${p.speaking ? ' speaking' : ''}${p.ringing ? ' ringing' : ''}" data-call-peer="${esc(p.user_id)}" aria-label="${esc(pName)}">
              <span class="call-peer-av">
                <span class="call-peer-circle" style="background:${avatarColor(p.avatar_color)}">${avatarInner(pName, p.avatar_url)}</span>
                ${p.deafened ? `<span class="call-peer-badge" title="Deafened">${icon('deafenOff')}</span>` : p.muted ? `<span class="call-peer-badge" title="Muted">${icon('micOff')}</span>` : ''}
              </span>
              <span class="call-peer-name">${esc(pName)}${p.ringing ? ' <span class="call-peer-ringtag">Ringing…</span>' : ''}</span>
              ${volHint ? `<span class="call-peer-tip">${esc(volHint)}</span>` : ''}
            </button>`;
          }).join('')}
        </div>
        <div class="call-dock">
          ${inThisCall ? `
            <div class="call-pill">
              <div class="call-ctl-grp">
                <button class="call-ctl${SO.voice.muted ? ' off' : ''}" id="csMute" title="${SO.voice.muted ? 'Unmute microphone' : 'Mute microphone'}" aria-label="Mute microphone">${icon(SO.voice.muted ? 'micOff' : 'mic')}</button>
                <button class="call-ctl-chev" id="csMicMenu" title="Microphone &amp; Auto-Gain options" aria-label="Microphone options" aria-haspopup="menu">${icon('chevron')}</button>
              </div>
              <span class="call-pill-sep"></span>
              <div class="call-ctl-grp">
                <button class="call-ctl${SO.voice.deafened ? ' off' : ''}" id="csDeafen" title="${SO.voice.deafened ? 'Undeafen audio' : 'Deafen audio'}" aria-label="Deafen audio">${icon(SO.voice.deafened ? 'deafenOff' : 'headphones')}</button>
                <button class="call-ctl-chev" id="csOutMenu" title="Output device" aria-label="Output device options" aria-haspopup="menu">${icon('chevron')}</button>
              </div>
            </div>
            <div class="call-pill">
              <button class="call-ctl" id="csClip" title="Save instant clip now" aria-label="Save instant clip">${icon('film')}</button>
              <button class="call-ctl" id="csBoost" title="Voice Boost, Auto-Gain &amp; Echo Cancellation" aria-label="Voice audio controls" aria-haspopup="menu">${icon('sliders')}</button>
              <button class="call-ctl live" id="csPing" title="${pingVal > 0 ? `Voice Connected · ${pingVal} ms · 64 kbps Fullband Opus` : 'Voice Connected · 64 kbps Fullband Opus'}" aria-label="Voice connection quality">${icon('bars')}</button>
              <button class="call-ctl" id="csMore" title="More call options" aria-label="More call options" aria-haspopup="menu">${icon('more')}</button>
            </div>
            <button class="call-hangup" id="csLeave" title="Disconnect" aria-label="Disconnect call">${icon('phoneOff')}</button>
          ` : isIncomingHere ? `
            <button class="btn btn-success call-join-big" id="csJoin">${icon('phone')}Join Call</button>
            <button class="btn call-decline-big" id="csDecline">${icon('phoneOff')}Decline</button>
          ` : `
            <button class="btn btn-success call-join-big" id="csJoin">${icon('phone')}Join Call</button>
          `}
        </div>
      </div>` : '';

    const callSys = isDm ? SO.callStartedAt.get(chId) : null;
    const callSysHtml = callSys ? `
      <div class="chat-sys">
        ${icon('phone')}
        <span><b>${esc(callSys.by)}</b> started a call · ${esc(new Date(callSys.ts).toLocaleTimeString([], { hour: 'numeric', minute: '2-digit' }))}</span>
      </div>` : '';

    // Members sidebar (for Servers AND Group Chats)
    const rosterUsers = isGroup
      ? (dm.members || []).map(u => ({ user: u, role: 'member' }))
      : (!isDm && SO.squadDetail?.members ? SO.squadDetail.members : []);
    const showSidePanel = SO.showPins || SO.chatSearchResults !== null;
    const showRoster = !showSidePanel && SO.showMembers && rosterUsers.length > 0 && (!isDm || isGroup);
    const onlineRoster = rosterUsers.filter(m => m.user.online);
    const offlineRoster = rosterUsers.filter(m => !m.user.online);

    const renderRosterRow = (m, off) => `
      <button class="sq-member-row${off ? ' off' : ''}" data-roster-user="${esc(m.user.username)}" data-roster-id="${esc(m.user.id)}" data-roster-role="${esc(m.role || 'member')}">
        <span class="dm-av-wrap" style="width:25px;height:25px">
          <span class="acct-av" style="background:${avatarColor(m.user.avatar_color)}">${avatarInner(m.user.display_name || m.user.username, m.user.avatar_url)}</span>
          <span class="dm-av-dot${statusDotClass(m.user)}"></span>
        </span>
        <span class="sq-item-name">${esc(m.user.display_name || m.user.username)}</span>
        ${m.role === 'owner' ? `<span class="sq-role owner" title="Server Owner">Owner</span>` : ''}
      </button>`;

    const membersHtml = showRoster ? `
      <aside class="sq-members">
        ${onlineRoster.length ? `<div class="sq-members-head">Online — ${onlineRoster.length}</div>${onlineRoster.map(m => renderRosterRow(m, false)).join('')}` : ''}
        ${offlineRoster.length ? `<div class="sq-members-head">Offline — ${offlineRoster.length}</div>${offlineRoster.map(m => renderRosterRow(m, true)).join('')}` : ''}
      </aside>` : '';

    const pinnedMsgs = msgs.filter(m => m.pinned);
    const pinnedCount = pinnedMsgs.length;
    let sidePanelHtml = '';
    if (SO.showPins) {
      sidePanelHtml = `<aside class="chat-side-panel">
        <div class="chat-side-head">
          <span>${icon('pin')} Pinned Messages (${pinnedCount})</span>
          <button class="icon-btn sm" id="sidePanelClose" title="Close">${icon('x')}</button>
        </div>
        <div class="chat-side-list">
          ${pinnedCount ? pinnedMsgs.slice().reverse().map(pm => `
            <div class="chat-side-card">
              <div class="chat-side-card-head">
                <b>${esc(pm.author_name)}</b>
                <span>${esc(fmtDate(pm.created_at))}</span>
              </div>
              <div class="chat-side-card-body">${formatMessageContent(pm.content) || (pm.clip ? esc(pm.clip.title) : pm.attachment ? esc(pm.attachment.filename) : '')}</div>
              <div class="chat-side-card-acts">
                <button class="btn btn-ghost" data-jump-mid="${esc(pm.id)}" style="height:24px;padding:0 8px;font-size:11.5px">Jump</button>
                <button class="btn btn-ghost" data-unpin-mid="${esc(pm.id)}" style="height:24px;padding:0 8px;font-size:11.5px">Unpin</button>
              </div>
            </div>
          `).join('') : '<div class="sq-empty-note" style="padding:18px 8px;text-align:center">No pinned messages in this channel yet. Hover any message and click Pin.</div>'}
        </div>
      </aside>`;
    } else if (SO.chatSearchResults !== null) {
      const sres = SO.chatSearchResults;
      sidePanelHtml = `<aside class="chat-side-panel">
        <div class="chat-side-head">
          <span>Search results (${sres.length})</span>
          <button class="icon-btn sm" id="sidePanelClose" title="Close">${icon('x')}</button>
        </div>
        <div class="chat-side-list">
          ${sres.length ? sres.slice().reverse().map(sm => `
            <div class="chat-side-card">
              <div class="chat-side-card-head">
                <b>${esc(sm.author_name)}</b>
                <span>${esc(fmtDate(sm.created_at))}</span>
              </div>
              <div class="chat-side-card-body">${formatMessageContent(sm.content)}</div>
              <div class="chat-side-card-acts">
                <button class="btn btn-ghost" data-jump-mid="${esc(sm.id)}" style="height:24px;padding:0 8px;font-size:11.5px">Jump</button>
              </div>
            </div>
          `).join('') : `<div class="sq-empty-note" style="padding:18px 8px;text-align:center">No messages matching “${esc(SO.chatSearch)}”.</div>`}
        </div>
      </aside>`;
    }

    // Reply or Edit Context Strip above composer
    let ctxBarHtml = '';
    if (SO.editingMsg) {
      ctxBarHtml = `<div class="chat-ctx-bar"><span>Editing message</span><button class="icon-btn sm" id="chatCtxCancel" title="Cancel (Esc)">${icon('x')}</button></div>`;
    } else if (SO.replyTo) {
      ctxBarHtml = `<div class="chat-ctx-bar"><span>Replying to <b>${esc(SO.replyTo.author_name)}</b></span><button class="icon-btn sm" id="chatCtxCancel" title="Cancel (Esc)">${icon('x')}</button></div>`;
    }

    const typingText = typingTextFor(chId);

    const prevInput = $('#chatInput', stage)?.value || '';
    const wasFocused = document.activeElement?.id === 'chatInput';
    const wasSearchFocused = document.activeElement?.id === 'chatSearchIn';

    const dmPeerBlocked = isDm && !isGroup && dm?.peer && isBlocked(dm.peer.id);

    const topLead = isGroup
      ? icon('users')
      : isDm && dm?.peer
        ? `<span class="top-av" style="background:${avatarColor(dm.peer.avatar_color)}">${avatarInner(dm.peer.display_name || dm.peer.username, dm.peer.avatar_url)}</span>`
        : icon('hash');

    let callSysInserted = !callSysHtml;
    const feedHtml = msgs.length
      ? msgs.map((m, i) => {
          const prev = msgs[i - 1];
          let prefix = '';
          if (!callSysInserted && callSys && m.created_at > callSys.ts) {
            prefix = callSysHtml;
            callSysInserted = true;
          }
          const daySep = (!prev || !sameDay(prev.created_at, m.created_at))
            ? `<div class="chat-day-sep">${esc(formatDayDivider(m.created_at))}</div>`
            : '';
          return prefix + daySep + buildMessageHtml(m, prev);
        }).join('') + (callSysInserted ? '' : callSysHtml)
      : (callSysHtml || `<div class="empty">
          <div class="empty-mark">${icon(isGroup ? 'users' : isDm ? 'chat' : 'hash')}</div>
          <h2>Start of ${isDm ? esc(title) : '#' + esc(title)}</h2>
          <p>Send a message, paste an image with Ctrl+V, or drag &amp; drop a file.</p>
        </div>`);

    stage.innerHTML = `
      <header class="topbar">
        <h1 class="page-title">
          ${isDm && !isGroup && dm?.peer ? `
            <button type="button" class="chat-title-btn" id="dmPeerProfBtn" title="View profile">
              ${topLead}
              <span>${esc(title)}</span>
              <span class="page-count">@${esc(dm.peer.username)}</span>
            </button>
          ` : `
            ${topLead}
            <span>${esc(title)}</span>
            ${isGroup ? `<span class="page-count">${dm.members?.length || 2} members</span>` : ''}
          `}
        </h1>
        <button class="icon-btn pin-badge${SO.showPins ? ' active' : ''}" id="chatPinsBtn" title="Pinned messages" aria-label="Pinned messages">
          ${icon('pin')}
          ${pinnedCount ? `<span class="pin-badge-cnt">${pinnedCount}</span>` : ''}
        </button>
        <div class="chat-search-box">
          ${icon('search')}
          <input id="chatSearchIn" type="text" value="${esc(SO.chatSearch)}" placeholder="Search ${isDm ? esc(title) : '#' + esc(title)}" spellcheck="false" autocomplete="off">
          ${SO.chatSearch ? `<button type="button" class="chat-search-clr" id="chatSearchClr" aria-label="Clear search">${icon('x')}</button>` : ''}
        </div>
        ${isGroup ? `
          <button class="icon-btn" id="grpAddBtn" title="Add friend to group">${icon('userPlus')}</button>
          <button class="icon-btn" id="grpRenameBtn" title="Rename group">${icon('pencil')}</button>
        ` : ''}
        ${isDm && !callActive && !dmPeerBlocked ? `
          <button class="btn btn-primary" id="dmCallBtn">
            ${icon('phone')}Voice Call
          </button>
        ` : ''}
        ${isDm && !isGroup && dm?.peer ? `
          <button class="icon-btn" id="dmMoreBtn" title="DM options" aria-label="DM options">${icon('more')}</button>
        ` : ''}
        ${(!isDm || isGroup) ? `
          <button class="btn btn-ghost${SO.showMembers ? ' open' : ''}" id="chatMembersBtn">${icon('users')}${rosterUsers.length}</button>
        ` : ''}
      </header>
      ${callStageHtml}
      <div class="sq-stage-body">
        <div class="chat-wrap" id="chatWrap">
          <div class="chat-feed" id="chatFeed">${feedHtml}</div>
          ${typingText ? `<div class="chat-typing" id="chatTyping">${esc(typingText)}</div>` : '<div class="chat-typing" id="chatTyping" hidden></div>'}
          ${ctxBarHtml}
          ${dmPeerBlocked ? `
            <div class="chat-blocked-bar">
              <span>You blocked <b>@${esc(dm.peer.username)}</b>. Unblock them to send messages or call.</span>
              <button class="btn" id="dmUnblockBtn">${icon('ban')}Unblock</button>
            </div>
          ` : `
            <form class="chat-composer" id="chatForm">
              <button class="icon-btn" type="button" id="chatAttachBtn" title="Attach file">${icon('paperclip')}</button>
              ${(S.clips.length || (!isDm && SO.squadClips.length)) ? `<button class="icon-btn" type="button" id="chatShareClipBtn" title="Share a clip">${icon('film')}</button>` : ''}
              <textarea class="field chat-textarea" id="chatInput" rows="1" placeholder="${SO.editingMsg ? 'Edit message…' : `Message ${isDm ? esc(title) : '#' + esc(title)}`}" autocomplete="off"></textarea>
              <button class="icon-btn" type="button" id="chatEmojiBtn" title="Insert emoji" aria-label="Insert emoji">${icon('smile')}</button>
              <button class="btn btn-primary" type="submit">${icon(SO.editingMsg ? 'check' : 'send')}${SO.editingMsg ? 'Save' : 'Send'}</button>
            </form>
          `}
        </div>
        ${sidePanelHtml || membersHtml}
      </div>
    `;

    const input = $('#chatInput', stage);
    const autoSizeInput = () => {
      if (!input) return;
      input.style.height = '38px';
      const next = clamp(input.scrollHeight, 38, 128);
      input.style.height = `${next}px`;
      input.style.overflowY = input.scrollHeight > 128 ? 'auto' : 'hidden';
    };
    if (input) {
      input.value = SO.editingMsg ? SO.editingMsg.content : prevInput;
      autoSizeInput();
      if (wasFocused || SO.editingMsg || SO.replyTo) input.focus();
    }
    const searchIn = $('#chatSearchIn', stage);
    if (wasSearchFocused && searchIn) {
      searchIn.focus();
      searchIn.setSelectionRange(searchIn.value.length, searchIn.value.length);
    }

    const feed = $('#chatFeed', stage);
    if (scrollBottom && feed) feed.scrollTop = feed.scrollHeight;

    // Topbar: Profile, Pins, Search, DM More
    $('#dmPeerProfBtn', stage)?.addEventListener('click', () => { if (dm?.peer) openUserProfileModal(dm.peer); });
    $('#dmUnblockBtn', stage)?.addEventListener('click', () => { if (dm?.peer) unblockUserById(dm.peer.id, dm.peer.username); });
    $('#dmMoreBtn', stage)?.addEventListener('click', e => {
      if (!dm?.peer) return;
      const muted = isChannelMuted(chId);
      const blocked = isBlocked(dm.peer.id);
      openMenu([
        { label: 'View Profile', icon: 'user', run: () => openUserProfileModal(dm.peer) },
        { label: `Copy @${dm.peer.username}`, icon: 'copy', run: () => call('copyText', { text: dm.peer.username }).then(() => toast('Username copied', 'success')) },
        { label: muted ? 'Unmute Notifications' : 'Mute Notifications', icon: 'bellOff', run: () => toggleChannelMute(chId, title) },
        '-',
        { label: 'Close DM', icon: 'x', run: () => closeDmConversation(dm) },
        { label: blocked ? `Unblock @${dm.peer.username}` : `Block @${dm.peer.username}`, icon: 'ban', danger: !blocked, run: () => blocked ? unblockUserById(dm.peer.id, dm.peer.username) : blockUserWithConfirm(dm.peer) },
      ], { anchor: e.currentTarget, align: 'right' });
    });
    $('#chatPinsBtn', stage)?.addEventListener('click', () => {
      SO.showPins = !SO.showPins;
      if (SO.showPins) SO.chatSearchResults = null;
      renderChatStage(stage, false, isDm);
    });
    $('#sidePanelClose', stage)?.addEventListener('click', () => {
      SO.showPins = false;
      SO.chatSearch = '';
      SO.chatSearchResults = null;
      renderChatStage(stage, false, isDm);
    });
    const runChatSearch = async q => {
      const trimmed = q.trim();
      if (!trimmed) {
        SO.chatSearchResults = null;
        renderChatStage(stage, false, isDm);
        return;
      }
      SO.showPins = false;
      try {
        const res = await call('listMessages', { channelId: chId, q: trimmed, limit: 40 });
        if (SO.chatSearch.trim() !== trimmed) return;
        SO.chatSearchResults = res || [];
        renderChatStage(stage, false, isDm);
      } catch (err) { toast(err.message, 'error'); }
    };
    searchIn?.addEventListener('input', () => {
      SO.chatSearch = searchIn.value;
      clearTimeout(SO.chatSearchTimer);
      if (!SO.chatSearch.trim()) {
        SO.chatSearchResults = null;
        renderChatStage(stage, false, isDm);
        return;
      }
      SO.chatSearchTimer = setTimeout(() => runChatSearch(SO.chatSearch), 240);
    });
    searchIn?.addEventListener('keydown', e => {
      if (e.key === 'Enter') { e.preventDefault(); clearTimeout(SO.chatSearchTimer); runChatSearch(searchIn.value); }
      else if (e.key === 'Escape') { SO.chatSearch = ''; SO.chatSearchResults = null; renderChatStage(stage, false, isDm); }
    });
    $('#chatSearchClr', stage)?.addEventListener('click', () => {
      SO.chatSearch = '';
      SO.chatSearchResults = null;
      renderChatStage(stage, false, isDm);
    });
    for (const jbtn of $$('[data-jump-mid]', stage)) {
      jbtn.addEventListener('click', () => {
        const el = $(`[data-mid="${CSS.escape(jbtn.dataset.jumpMid)}"]`, stage);
        if (el) {
          el.scrollIntoView({ behavior: 'smooth', block: 'center' });
          el.classList.remove('flash');
          void el.offsetWidth;
          el.classList.add('flash');
          setTimeout(() => el.classList.remove('flash'), 1200);
        } else {
          toast('Message is older than the currently loaded messages', 'info');
        }
      });
    }
    for (const ubtn of $$('[data-unpin-mid]', stage)) {
      ubtn.addEventListener('click', async () => {
        try {
          const updated = await call('togglePinMessage', { messageId: ubtn.dataset.unpinMid });
          replaceMessage(updated);
          renderChatStage(stage, false, isDm);
          toast('Unpinned message', 'info');
        } catch (err) { toast(err.message, 'error'); }
      });
    }

    // Topbar & Call Stage handlers
    const toggleCall = () => {
      if (inThisCall) {
        call('leaveVoice').then(applyVoiceState).catch(e => toast(e.message, 'error'));
      } else {
        if (!effectiveCallParts.length && SO.user) {
          SO.callStartedAt.set(chId, { by: SO.user.display_name || SO.user.username, ts: Date.now() });
          const ringTargets = (isGroup ? (dm.members || []) : (dm?.peer ? [dm.peer] : []))
            .filter(u => u && u.id !== SO.user?.id && u.online)
            .map(u => u.id);
          startCallRinging(chId, ringTargets);
        }
        call('joinVoice', { channelId: chId, label: isGroup ? title : `DM · ${title}` })
          .then(applyVoiceState)
          .catch(e => toast(e.message, 'error'));
      }
    };
    $('#dmCallBtn', stage)?.addEventListener('click', toggleCall);
    $('#csJoin', stage)?.addEventListener('click', () => {
      if (isIncomingHere && SO.incomingCall) answerIncomingCall(SO.incomingCall);
      else toggleCall();
    });
    $('#csDecline', stage)?.addEventListener('click', () => {
      stopRinging();
      call('declineCall', { channelId: chId }).catch(() => {});
      renderSquadsView();
    });
    $('#csLeave', stage)?.addEventListener('click', toggleCall);
    $('#csMute', stage)?.addEventListener('click', () => call('setVoiceMute', { muted: !SO.voice.muted }).then(applyVoiceState).catch(e => toast(e.message, 'error')));
    $('#csDeafen', stage)?.addEventListener('click', () => call('setVoiceDeafen', { deafened: !SO.voice.deafened }).then(applyVoiceState).catch(e => toast(e.message, 'error')));
    $('#csMicMenu', stage)?.addEventListener('click', e => openMicQuickMenu(e.currentTarget));
    $('#csOutMenu', stage)?.addEventListener('click', e => openOutputQuickMenu(e.currentTarget));
    $('#csBoost', stage)?.addEventListener('click', e => openMicQuickMenu(e.currentTarget));
    $('#csClip', stage)?.addEventListener('click', () => {
      call('saveClip', { duration: 30, quality: 'full' })
        .then(() => toast('Saving instant clip…', 'success'))
        .catch(e => toast(e.message, 'error'));
    });
    $('#csPing', stage)?.addEventListener('click', e => {
      const ms = SO.voice.pingMs || 0;
      const mode = SO.voice.transport || 'UDP';
      openMenu([
        { label: ms > 0 ? `Latency: ${ms} ms (${mode})` : `Connected (${mode})`, icon: 'wifi', disabled: true, run: () => {} },
        { label: 'Codec: 64 kbps Fullband Opus (20 kHz) · AEC3 + AGC', icon: 'vol', disabled: true, run: () => {} },
        '-',
        { label: 'Voice & Audio Settings…', icon: 'sliders', run: () => navigateTo('settings') },
      ], { anchor: e.currentTarget });
    });
    $('#csMore', stage)?.addEventListener('click', e => {
      openMenu([
        ...(isGroup ? [{ label: 'Add Friend to Group…', icon: 'userPlus', run: () => openAddGroupMemberModal(dm) }]
          : isDm && dm?.peer ? [{ label: 'Start Group Call with Friend…', icon: 'users', run: () => openNewDmOrGroupModal([dm.peer.username]) }] : []),
        { label: 'Change Profile Picture…', icon: 'camera', run: () => openProfileModal(true) },
        { label: 'Voice & Audio Settings…', icon: 'sliders', run: () => navigateTo('settings') },
        '-',
        { label: 'Disconnect Call', icon: 'phoneOff', danger: true, run: toggleCall },
      ], { anchor: e.currentTarget });
    });
    $('#grpAddBtn', stage)?.addEventListener('click', () => openAddGroupMemberModal(dm));
    $('#grpRenameBtn', stage)?.addEventListener('click', () => openRenameGroupModal(dm));
    $('#chatMembersBtn', stage)?.addEventListener('click', () => {
      SO.showPins = false;
      SO.chatSearchResults = null;
      SO.showMembers = !SO.showMembers;
      renderChatStage(stage, false, isDm);
    });
    $('#chatCtxCancel', stage)?.addEventListener('click', () => { SO.replyTo = SO.editingMsg = null; renderChatStage(stage, false, isDm); });

    for (const pbtn of $$('[data-call-peer]', stage)) {
      pbtn.addEventListener('click', () => {
        const peer = callParts.find(p => p.user_id === pbtn.dataset.callPeer);
        if (peer && peer.user_id !== SO.user?.id) openPeerVolumePopover(peer, pbtn.getBoundingClientRect());
      });
      pbtn.addEventListener('contextmenu', e => {
        e.preventDefault();
        const uid = pbtn.dataset.callPeer;
        if (!uid || uid === SO.user?.id) return;
        const peer = callStagePeers.find(p => p.user_id === uid);
        const u = findKnownUserById(uid, peer ? {
          id: uid, username: peer.username, display_name: peer.display_name,
          avatar_color: peer.avatar_color, avatar_url: peer.avatar_url, online: !peer.ringing,
        } : null);
        if (u) openUserContextMenu(u, { at: { x: e.clientX, y: e.clientY } });
      });
    }

    // Members roster click / right-click -> Discord-style profile menu (Profile, Message, Call, User Volume, Mute, Block, Kick)
    const mySquadOwner = !isDm && SO.user && SO.squadDetail?.squad?.owner_id === SO.user.id;
    const openRosterMenu = (rrow, at) => {
      const uname = rrow.dataset.rosterUser, uid = rrow.dataset.rosterId, role = rrow.dataset.rosterRole;
      if (!uname || uid === SO.user?.id) return;
      const u = findKnownUserById(uid, { id: uid, username: uname, display_name: uname });
      const canKick = mySquadOwner && role !== 'owner' && SO.activeSquadId;
      openUserContextMenu(u, at
        ? { at, squadId: !isDm ? SO.activeSquadId : null, canKick }
        : { anchor: rrow, align: 'right', squadId: !isDm ? SO.activeSquadId : null, canKick });
    };
    for (const rrow of $$('[data-roster-user]', stage)) {
      rrow.addEventListener('click', () => openRosterMenu(rrow, null));
      rrow.addEventListener('contextmenu', e => { e.preventDefault(); openRosterMenu(rrow, { x: e.clientX, y: e.clientY }); });
    }

    // Composer: Attach, Drag & Drop, Share Clip, Emoji Picker, Typing, Paste Image, ArrowUp Edit, Submit
    $('#chatAttachBtn', stage)?.addEventListener('click', async () => {
      try {
        const msg = await call('attachFileToChannel', { channelId: chId, replyToId: SO.replyTo?.id });
        if (msg) { SO.replyTo = null; pushMessage(msg); renderChatStage(stage, true, isDm); }
      } catch (e) { toast(e.message, 'error'); }
    });
    $('#chatShareClipBtn', stage)?.addEventListener('click', () => {
      if (!isDm && SO.squadClips.length) {
        openMenu([
          ...(S.clips.length ? [{ label: 'Share from My Clips…', icon: 'upload', run: () => openShareLocalClipToChannelModal(chId, title, isDm) }, '-'] : []),
          ...SO.squadClips.slice(0, 12).map(c => ({
            label: c.title, icon: 'film', run: async () => {
              try {
                const msg = await call('sendMessage', { channelId: chId, content: '', clipId: c.id, replyToId: SO.replyTo?.id });
                SO.replyTo = null;
                pushMessage(msg);
                renderChatStage(stage, true, isDm);
              } catch (e) { toast(e.message, 'error'); }
            },
          })),
        ], { anchor: $('#chatShareClipBtn', stage) });
      } else {
        openShareLocalClipToChannelModal(chId, title, isDm);
      }
    });
    $('#chatEmojiBtn', stage)?.addEventListener('click', e => {
      openEmojiPicker(e.currentTarget, em => {
        if (!input) return;
        const start = input.selectionStart ?? input.value.length;
        const end = input.selectionEnd ?? input.value.length;
        input.value = input.value.slice(0, start) + em + input.value.slice(end);
        const pos = start + em.length;
        input.focus();
        input.setSelectionRange(pos, pos);
        autoSizeInput();
      });
    });

    const uploadDroppedOrPastedFile = file => {
      if (!file) return;
      if (file.size > 20 * 1024 * 1024) { toast('File must be smaller than 20 MB for quick upload', 'error'); return; }
      const reader = new FileReader();
      reader.onload = async () => {
        try {
          const ext = (file.type?.split('/')[1] || 'bin').replace(/[^a-z0-9]/gi, '');
          const caption = input?.value?.trim() || '';
          if (input) { input.value = ''; autoSizeInput(); }
          const msg = await call('pasteAttachment', {
            channelId: chId,
            filename: file.name || `upload.${ext}`,
            contentType: file.type || 'application/octet-stream',
            dataBase64: String(reader.result || ''),
            content: caption,
            replyToId: SO.replyTo?.id,
          });
          SO.replyTo = null;
          pushMessage(msg);
          renderChatStage(stage, true, isDm);
        } catch (err) { toast('Upload failed: ' + err.message, 'error'); }
      };
      reader.readAsDataURL(file);
    };

    const chatWrap = $('#chatWrap', stage);
    if (chatWrap && !dmPeerBlocked) {
      let dragDepth = 0;
      chatWrap.addEventListener('dragenter', e => { if (e.dataTransfer?.types?.includes('Files')) { e.preventDefault(); dragDepth++; chatWrap.classList.add('drag-over'); } });
      chatWrap.addEventListener('dragover', e => { if (e.dataTransfer?.types?.includes('Files')) e.preventDefault(); });
      chatWrap.addEventListener('dragleave', () => { dragDepth = Math.max(0, dragDepth - 1); if (!dragDepth) chatWrap.classList.remove('drag-over'); });
      chatWrap.addEventListener('drop', e => {
        dragDepth = 0;
        chatWrap.classList.remove('drag-over');
        const file = e.dataTransfer?.files?.[0];
        if (file) { e.preventDefault(); uploadDroppedOrPastedFile(file); }
      });
    }

    input?.addEventListener('input', () => {
      autoSizeInput();
      const now = Date.now();
      if (input.value.trim() && now - SO.lastTypingSent > 3000) {
        SO.lastTypingSent = now;
        call('sendTyping', { channelId: chId }).catch(() => {});
      }
    });
    input?.addEventListener('keydown', e => {
      if (e.key === 'Enter' && !e.shiftKey) {
        e.preventDefault();
        $('#chatForm', stage)?.requestSubmit();
        return;
      }
      if (e.key === 'ArrowUp' && !input.value && !SO.editingMsg) {
        const lastMine = msgs.slice().reverse().find(m => m.author_id === SO.user?.id && m.content);
        if (lastMine) {
          e.preventDefault();
          SO.replyTo = null;
          SO.editingMsg = lastMine;
          renderChatStage(stage, false, isDm);
        }
        return;
      }
      if (e.key === 'Escape' && (SO.replyTo || SO.editingMsg)) {
        e.preventDefault();
        e.stopPropagation();
        SO.replyTo = SO.editingMsg = null;
        renderChatStage(stage, false, isDm);
      }
    });
    input?.addEventListener('paste', e => {
      const items = [...(e.clipboardData?.items || [])];
      const imgItem = items.find(it => it.type.startsWith('image/'));
      if (!imgItem) return;
      const file = imgItem.getAsFile();
      if (!file) return;
      e.preventDefault();
      uploadDroppedOrPastedFile(file);
    });

    $('#chatForm', stage)?.addEventListener('submit', async e => {
      e.preventDefault();
      const text = input.value.trim();
      if (!text) return;
      input.value = '';
      autoSizeInput();
      try {
        if (SO.editingMsg) {
          const updated = await call('editMessage', { messageId: SO.editingMsg.id, content: text });
          SO.editingMsg = null;
          replaceMessage(updated);
          renderChatStage(stage, false, isDm);
        } else {
          const msg = await call('sendMessage', { channelId: chId, content: text, replyToId: SO.replyTo?.id });
          SO.replyTo = null;
          pushMessage(msg);
          renderChatStage(stage, true, isDm);
        }
        $('#chatInput', stage)?.focus();
      } catch (err) {
        input.value = text;
        autoSizeInput();
        toast(err.message, 'error');
      }
    });

    // Feed click delegation: Links, Author Profile, Blocked Toggle, Clip embed, Lightbox, Reactions, Hover actions
    feed?.addEventListener('click', async e => {
      const extLink = e.target.closest('a[data-ext-url]');
      if (extLink) {
        e.preventDefault();
        call('openUrl', { url: extLink.dataset.extUrl }).catch(() => {});
        return;
      }
      const revealBtn = e.target.closest('[data-toggle-blk]');
      if (revealBtn) {
        const mid = revealBtn.dataset.toggleBlk;
        if (SO.revealedBlockedMsgs.has(mid)) SO.revealedBlockedMsgs.delete(mid);
        else SO.revealedBlockedMsgs.add(mid);
        renderChatStage(stage, false, isDm);
        return;
      }
      const authorEl = e.target.closest('[data-author-uid]');
      if (authorEl) {
        const uid = authorEl.dataset.authorUid;
        const m = msgs.find(x => x.author_id === uid);
        const u = findKnownUserById(uid, m ? { id: uid, username: m.author_name, display_name: m.author_name, avatar_color: m.author_color, avatar_url: m.author_avatar_url, online: false } : null);
        if (u) openUserProfileModal(u, { squadId: !isDm ? SO.activeSquadId : null, canKick: mySquadOwner && uid !== SO.user?.id });
        return;
      }
      const act = e.target.closest('[data-mact]');
      if (act) {
        const mid = act.dataset.mid;
        const m = msgs.find(x => x.id === mid);
        if (!m) return;
        const a = act.dataset.mact;
        if (a === 'react') {
          try {
            const reactions = await call('toggleMessageReaction', { messageId: mid, emoji: act.dataset.emoji });
            m.reactions = reactions;
            renderChatStage(stage, false, isDm);
          } catch (err) { toast(err.message, 'error'); }
        } else if (a === 'reactPick') {
          openEmojiPicker(act, async em => {
            try {
              const reactions = await call('toggleMessageReaction', { messageId: mid, emoji: em });
              m.reactions = reactions;
              renderChatStage(stage, false, isDm);
            } catch (err) { toast(err.message, 'error'); }
          });
        } else if (a === 'reply') {
          SO.editingMsg = null;
          SO.replyTo = m;
          renderChatStage(stage, false, isDm);
        } else if (a === 'pin') {
          try {
            const updated = await call('togglePinMessage', { messageId: mid });
            replaceMessage(updated);
            renderChatStage(stage, false, isDm);
            toast(updated.pinned ? 'Pinned message' : 'Unpinned message', 'success');
          } catch (err) { toast(err.message, 'error'); }
        } else if (a === 'copy') {
          if (m.content) call('copyText', { text: m.content }).then(() => toast('Message copied', 'success')).catch(() => {});
        } else if (a === 'edit') {
          SO.replyTo = null;
          SO.editingMsg = m;
          renderChatStage(stage, false, isDm);
        } else if (a === 'delete') {
          if (!await confirmDialog({ title: 'Delete message?', text: 'This message will be permanently removed.', confirm: 'Delete', danger: true })) return;
          try {
            await call('deleteMessage', { messageId: mid });
            removeMessageById(chId, mid);
            renderChatStage(stage, false, isDm);
          } catch (err) { toast(err.message, 'error'); }
        }
        return;
      }
      const rpill = e.target.closest('.react-pill[data-msg-react]');
      if (rpill) {
        const mid = rpill.dataset.msgReact, emoji = rpill.dataset.emoji;
        const m = msgs.find(x => x.id === mid);
        try {
          const reactions = await call('toggleMessageReaction', { messageId: mid, emoji });
          if (m) m.reactions = reactions;
          renderChatStage(stage, false, isDm);
        } catch (err) { toast(err.message, 'error'); }
        return;
      }
      const emb = e.target.closest('.chat-embed[data-msg-id]');
      if (emb) {
        const m = msgs.find(x => x.id === emb.dataset.msgId);
        if (m?.clip) openSquadClipViewer(m.clip);
        return;
      }
      const img = e.target.closest('.chat-att-img[data-url]');
      if (img) {
        openModal({
          title: img.alt || 'Image',
          cls: 'viewer',
          body: `<img class="lightbox-img" src="${esc(img.dataset.url)}" alt="${esc(img.alt || '')}">`,
          actions: [
            { label: 'Open in Browser', run: () => call('openUrl', { url: img.dataset.url }).catch(() => {}) },
            { label: 'Close', kind: 'primary' },
          ],
        });
      }
    });
    feed?.addEventListener('contextmenu', e => {
      const authorEl = e.target.closest('[data-author-uid]');
      if (!authorEl) return;
      const uid = authorEl.dataset.authorUid;
      if (!uid || uid === SO.user?.id) return;
      e.preventDefault();
      const m = msgs.find(x => x.author_id === uid);
      const u = findKnownUserById(uid, m ? { id: uid, username: m.author_name, display_name: m.author_name, avatar_color: m.author_color, avatar_url: m.author_avatar_url, online: false } : null);
      if (u) openUserContextMenu(u, { at: { x: e.clientX, y: e.clientY }, squadId: !isDm ? SO.activeSquadId : null, canKick: mySquadOwner });
    });
  }

  function buildMessageHtml(m, prev) {
    const blockedAuthor = isBlocked(m.author_id);
    if (blockedAuthor && !SO.revealedBlockedMsgs.has(m.id)) {
      return `<div class="chat-blocked" data-mid="${esc(m.id)}">
        <span>Blocked message from <b>${esc(m.author_name)}</b></span>
        <button type="button" class="chat-blocked-btn" data-toggle-blk="${esc(m.id)}">Show message</button>
      </div>`;
    }
    const grouped = prev && !isBlocked(prev.author_id) && sameDay(prev.created_at, m.created_at)
      && prev.author_id === m.author_id && !m.reply_to_id && (m.created_at - prev.created_at) < 300_000;
    const isMine = SO.user && m.author_id === SO.user.id;
    const isOwner = SO.user && SO.space === 'squad' && SO.squadDetail?.squad?.owner_id === SO.user.id;
    const canDelete = isMine || isOwner;
    const canPin = SO.space === 'home' || isOwner || isMine;

    const replyHtml = m.reply_to_author ? `
      <div class="chat-reply-bar">
        ${icon('reply')}<b>${esc(m.reply_to_author)}</b><span>${esc(m.reply_to_preview || '')}</span>
      </div>` : '';

    const clipHtml = m.clip ? `
      <div class="chat-embed" data-msg-id="${esc(m.id)}">
        <div class="chat-embed-thumb">
          ${m.clip.thumb_url ? `<img src="${esc(m.clip.thumb_url)}" alt="" loading="lazy">` : icon('film')}
          <span class="chat-embed-play">${icon('play')}</span>
        </div>
        <div class="chat-embed-info">
          <b>${esc(m.clip.title)}</b>
          <span>${esc([m.clip.game, m.clip.duration ? fmtDur(m.clip.duration) : ''].filter(Boolean).join(' · ') || 'Watch clip')}</span>
        </div>
      </div>` : '';

    let attHtml = '';
    if (m.attachment) {
      const ct = (m.attachment.content_type || '').toLowerCase();
      if (ct.startsWith('image/')) {
        attHtml = `<img class="chat-att-img" src="${esc(m.attachment.url)}" data-url="${esc(m.attachment.url)}" alt="${esc(m.attachment.filename)}" loading="lazy">`;
      } else if (ct.startsWith('video/') || /\.(mp4|webm|mov|m4v)$/i.test(m.attachment.filename || '')) {
        attHtml = `<video class="chat-att-video" src="${esc(m.attachment.url)}" controls preload="metadata" playsinline></video>`;
      } else {
        attHtml = `<a class="chat-att-file" href="${esc(m.attachment.url)}" target="_blank">${icon('paperclip')}<span>${esc(m.attachment.filename)}</span><span class="muted">${fmtSize(m.attachment.size_bytes)}</span></a>`;
      }
    }

    const reactsHtml = (m.reactions?.length) ? `<div class="react-row">${m.reactions.map(r => `
      <button class="react-pill${r.reacted_by_me ? ' on' : ''}" data-msg-react="${esc(m.id)}" data-emoji="${esc(r.emoji)}">${esc(r.emoji)} ${r.count}</button>
    `).join('')}</div>` : '';

    const shortTime = new Date(m.created_at).toLocaleTimeString([], { hour: '2-digit', minute: '2-digit' });

    return `<div class="chat-msg${grouped ? '' : ' first'}${SO.editingMsg?.id === m.id ? ' editing' : ''}" data-mid="${esc(m.id)}">
      ${grouped
        ? `<span class="chat-av-spacer">${esc(shortTime)}</span>`
        : `<span class="chat-av clickable" data-author-uid="${esc(m.author_id)}" style="background:${avatarColor(m.author_color)}" title="View profile">${avatarInner(m.author_name, m.author_avatar_url)}</span>`}
      <div class="chat-body">
        ${replyHtml}
        ${!grouped ? `<div class="chat-head">
          <span class="chat-author clickable" data-author-uid="${esc(m.author_id)}" style="color:${avatarColor(m.author_color)}">${esc(m.author_name)}</span>
          <span class="chat-time">${esc(fmtDate(m.created_at))}</span>
          ${m.pinned ? `<span class="chat-pin-tag">${icon('pin')}Pinned</span>` : ''}
          ${blockedAuthor ? `<button type="button" class="chat-blocked-btn" data-toggle-blk="${esc(m.id)}" style="margin-left:6px">Hide</button>` : ''}
        </div>` : (m.pinned ? `<div class="chat-head"><span class="chat-pin-tag">${icon('pin')}Pinned</span></div>` : '')}
        ${m.content ? `<div class="chat-text">${formatMessageContent(m.content)}${m.edited_at ? '<span class="chat-edited">(edited)</span>' : ''}</div>` : ''}
        ${clipHtml}
        ${attHtml}
        ${reactsHtml}
      </div>
      <div class="msg-actions">
        ${QUICK_MSG_REACTIONS.map(em => `<button class="msg-act" data-mact="react" data-mid="${esc(m.id)}" data-emoji="${em}" title="React ${em}">${em}</button>`).join('')}
        <button class="msg-act" data-mact="reactPick" data-mid="${esc(m.id)}" title="Add reaction">${icon('smile')}</button>
        <button class="msg-act" data-mact="reply" data-mid="${esc(m.id)}" title="Reply">${icon('reply')}</button>
        ${canPin ? `<button class="msg-act" data-mact="pin" data-mid="${esc(m.id)}" title="${m.pinned ? 'Unpin message' : 'Pin message'}">${icon('pin')}</button>` : ''}
        ${m.content ? `<button class="msg-act" data-mact="copy" data-mid="${esc(m.id)}" title="Copy text">${icon('copy')}</button>` : ''}
        ${isMine && m.content ? `<button class="msg-act" data-mact="edit" data-mid="${esc(m.id)}" title="Edit">${icon('pencil')}</button>` : ''}
        ${canDelete ? `<button class="msg-act danger" data-mact="delete" data-mid="${esc(m.id)}" title="Delete">${icon('trash')}</button>` : ''}
      </div>
    </div>`;
  }

  function pushMessage(msg) {
    const list = SO.messages.get(msg.channel_id) || [];
    if (!list.some(x => x.id === msg.id)) {
      list.push(msg);
      SO.messages.set(msg.channel_id, list);
    }
    const dm = SO.dms.find(d => d.channel_id === msg.channel_id);
    if (dm) {
      dm.last_message = msg.content || (msg.clip ? 'Shared a clip' : msg.attachment ? 'Shared a file' : '');
      dm.last_message_at = msg.created_at;
    }
  }
  function replaceMessage(msg) {
    const list = SO.messages.get(msg.channel_id);
    if (!list) return;
    const i = list.findIndex(x => x.id === msg.id);
    if (i >= 0) list[i] = msg;
  }
  function removeMessageById(channelId, msgId) {
    const list = SO.messages.get(channelId);
    if (list) SO.messages.set(channelId, list.filter(x => x.id !== msgId));
  }

  function typingTextFor(channelId) {
    const map = SO.typing.get(channelId);
    if (!map) return '';
    const now = Date.now();
    const names = [];
    for (const [uid, info] of map) {
      if (info.until > now && uid !== SO.user?.id) names.push(info.name);
      else map.delete(uid);
    }
    if (!names.length) return '';
    if (names.length === 1) return `${names[0]} is typing…`;
    if (names.length === 2) return `${names[0]} and ${names[1]} are typing…`;
    return `${names[0]}, ${names[1]} and others are typing…`;
  }

  function refreshTypingDom() {
    const chId = activeChannel();
    const el = $('#chatTyping');
    if (!el || !chId) return;
    const txt = typingTextFor(chId);
    el.textContent = txt;
    el.hidden = !txt;
  }

  /* ============================================================
     Squad Clip Viewer Modal (Hardware <video> + Reactions + Comments)
     ============================================================ */
  async function openSquadClipViewer(clip) {
    const canDelete = SO.user && (clip.uploader_id === SO.user.id || SO.squadDetail?.squad?.owner_id === SO.user.id);
    const watchUrl = `${serverBase()}/watch/${clip.id}`;

    const m = openModal({
      title: clip.title,
      cls: 'viewer',
      body: `
        <div class="viewer-video">
          <video src="${esc(clip.stream_url)}" ${clip.thumb_url ? `poster="${esc(clip.thumb_url)}"` : ''} controls autoplay playsinline></video>
        </div>
        <div class="viewer-meta">
          <div class="muted">${esc([clip.uploader_name, clip.game, fmtDate(clip.created_at), clip.size_bytes ? fmtSize(clip.size_bytes) : ''].filter(Boolean).join(' · '))}</div>
          <div class="react-row" id="viewerReacts" style="margin:0"></div>
        </div>
        <div class="viewer-comments">
          <div class="panel-title" style="margin:0">Comments</div>
          <div class="viewer-comment-list" id="viewerComments"><div class="muted">Loading comments…</div></div>
          <form class="viewer-comment-form" id="viewerCommentForm">
            <input class="field" id="viewerCommentIn" type="text" placeholder="Write a comment…" autocomplete="off">
            <button class="btn btn-primary" type="submit">Post</button>
          </form>
        </div>
      `,
      actions: [
        ...(canDelete ? [{
          label: 'Delete clip', kind: 'danger', run: async () => {
            if (!await confirmDialog({ title: 'Delete Squad clip?', text: `Remove “${clip.title}” from the Squad?`, confirm: 'Delete', danger: true })) return;
            try {
              await call('deleteSquadClip', { clipId: clip.id });
              SO.squadClips = SO.squadClips.filter(c => c.id !== clip.id);
              m.close();
              if (S.view === 'squads') renderSquadStage();
              toast('Clip deleted from Squad', 'success');
            } catch (e) { toast(e.message, 'error'); }
          },
        }] : []),
        { label: 'Copy watch link', run: () => call('copyText', { text: watchUrl }).then(() => toast('Watch link copied', 'success')) },
        { label: 'Close', kind: 'primary' },
      ],
    });

    const renderReacts = () => {
      const box = $('#viewerReacts', m.el);
      if (!box) return;
      box.innerHTML = REACTIONS.map(([key, em]) => {
        const found = (clip.reactions || []).find(r => r.emoji === key);
        const cnt = found?.count || 0;
        return `<button class="react-pill${found?.reacted_by_me ? ' on' : ''}" data-emoji="${key}">${em}${cnt ? ` ${cnt}` : ''}</button>`;
      }).join('');
    };
    renderReacts();
    $('#viewerReacts', m.el)?.addEventListener('click', async e => {
      const btn = e.target.closest('.react-pill');
      if (!btn) return;
      try {
        clip.reactions = await call('toggleReaction', { clipId: clip.id, emoji: btn.dataset.emoji });
        renderReacts();
        if (S.view === 'squads' && SO.space === 'squad' && SO.section === 'clips') renderSquadStage();
      } catch (err) { toast(err.message, 'error'); }
    });

    let comments = [];
    const renderComments = () => {
      const listEl = $('#viewerComments', m.el);
      if (!listEl) return;
      if (!comments.length) { listEl.innerHTML = '<div class="muted" style="font-size:12px">No comments yet.</div>'; return; }
      listEl.innerHTML = comments.map(c => `
        <div class="chat-msg first" style="padding:3px 0">
          <span class="chat-av" style="width:24px;height:24px;font-size:11px;background:${avatarColor(c.avatar_color)}">${avatarInner(c.display_name || c.username, c.avatar_url)}</span>
          <div class="chat-body">
            <div class="chat-head">
              <span class="chat-author" style="font-size:12.5px;color:${avatarColor(c.avatar_color)}">${esc(c.display_name || c.username)}</span>
              <span class="chat-time">${esc(fmtDate(c.created_at))}</span>
            </div>
            <div class="chat-text" style="font-size:12.5px">${esc(c.content)}</div>
          </div>
        </div>
      `).join('');
      listEl.scrollTop = listEl.scrollHeight;
    };

    try { comments = (await call('listClipComments', { clipId: clip.id })) || []; renderComments(); }
    catch { comments = []; renderComments(); }

    $('#viewerCommentForm', m.el)?.addEventListener('submit', async e => {
      e.preventDefault();
      const inp = $('#viewerCommentIn', m.el);
      const content = inp.value.trim();
      if (!content) return;
      inp.value = '';
      try {
        const posted = await call('postClipComment', { clipId: clip.id, content });
        comments.push(posted);
        clip.comment_count = (clip.comment_count || 0) + 1;
        renderComments();
      } catch (err) { inp.value = content; toast(err.message, 'error'); }
    });
  }

  /* ============================================================
     DM & Group Chat Actions + Modals
     ============================================================ */
  async function openDmByUsername(username, startCall) {
    try {
      const dm = await call('createDm', { username });
      upsertDm(dm);
      SO.space = 'home';
      SO.homeSection = 'dm';
      SO.activeDm = dm;
      SO.activeChannelId = dm.channel_id;
      SO.replyTo = SO.editingMsg = null;
      SO.unread.delete(dm.channel_id);
      show('squads');
      renderAllSocial();
      loadChannelMessages(dm.channel_id);
      if (startCall) {
        if (SO.user) SO.callStartedAt.set(dm.channel_id, { by: SO.user.display_name || SO.user.username, ts: Date.now() });
        const vs = await call('joinVoice', { channelId: dm.channel_id, label: `DM · ${dmTitle(dm)}` });
        applyVoiceState(vs);
      }
    } catch (err) { toast(err.message, 'error'); }
  }

  function upsertDm(conv) {
    if (!conv?.channel_id) return;
    const idx = SO.dms.findIndex(d => d.channel_id === conv.channel_id);
    if (idx >= 0) SO.dms[idx] = conv;
    else SO.dms.unshift(conv);
    if (SO.activeDm?.channel_id === conv.channel_id) SO.activeDm = conv;
  }

  function upsertFriend(entry) {
    if (!entry?.user) return;
    const idx = SO.friends.findIndex(f => f.user.id === entry.user.id);
    if (idx >= 0) SO.friends[idx] = entry;
    else SO.friends.unshift(entry);
  }

  function openNewDmOrGroupModal(preselected = []) {
    const friends = SO.friends.filter(f => f.status === 'accepted');
    const selected = new Set(Array.isArray(preselected) ? preselected : []);

    const m = openModal({
      title: 'New Message or Group Chat',
      body: `<div class="form-stack">
        ${friends.length ? `
          <div style="font-size:12px;color:var(--text-2)">Select 1 friend for a Direct Message, or 2+ for a Group Chat:</div>
          <div class="pick-list" id="grpPickList">
            ${friends.map(f => `
              <label class="pick-row">
                <input type="checkbox" value="${esc(f.user.username)}"${selected.has(f.user.username) ? ' checked' : ''}>
                <span class="acct-av" style="background:${avatarColor(f.user.avatar_color)}">${avatarInner(f.user.display_name || f.user.username, f.user.avatar_url)}</span>
                <span class="pick-row-meta"><b>${esc(f.user.display_name || f.user.username)}</b><span>@${esc(f.user.username)}</span></span>
              </label>
            `).join('')}
          </div>` : ''}
        <label><span>Or type @username(s) (comma-separated)</span><input class="field" id="mDmManual" placeholder="e.g. fendo, bajciboss" spellcheck="false" autocomplete="off"${friends.length ? '' : ' autofocus'}></label>
        <label id="mGrpNameRow"${selected.size >= 2 ? '' : ' hidden'}><span>Group name (optional)</span><input class="field" id="mGrpName" placeholder="e.g. Late Night Stack" maxlength="64"></label>
        <p class="field-error" id="mErr" hidden></p>
      </div>`,
      actions: [{ label: 'Cancel' }, { label: selected.size >= 2 ? 'Create Group' : 'Start Chat', kind: 'primary', run: submit }],
    });

    const manual = $('#mDmManual', m.el);
    const grpRow = $('#mGrpNameRow', m.el);
    const grpName = $('#mGrpName', m.el);
    const err = $('#mErr', m.el);
    const submitBtn = $('.modal-foot .btn-primary', m.el);

    const collectUsers = () => {
      const set = new Set();
      for (const cb of $$('#grpPickList input:checked', m.el)) set.add(cb.value);
      for (const raw of manual.value.split(/[\s,]+/)) {
        const u = raw.trim().replace(/^@/, '');
        if (u) set.add(u);
      }
      return [...set];
    };
    const updateUi = () => {
      const list = collectUsers();
      const isGrp = list.length >= 2 || grpName.value.trim().length > 0;
      grpRow.hidden = list.length < 2 && !grpName.value.trim();
      if (submitBtn) submitBtn.textContent = isGrp ? 'Create Group' : 'Start DM';
    };
    $('#grpPickList', m.el)?.addEventListener('change', updateUi);
    manual.addEventListener('input', updateUi);
    manual.addEventListener('keydown', e => { if (e.key === 'Enter') submit(); });
    updateUi();

    async function submit() {
      const users = collectUsers();
      if (!users.length) { err.textContent = 'Select or type at least one friend'; err.hidden = false; return; }
      m.busy = true;
      try {
        if (users.length === 1 && !grpName.value.trim()) {
          m.close();
          await openDmByUsername(users[0], false);
        } else {
          const conv = await call('createGroupDm', { name: grpName.value.trim() || undefined, usernames: users });
          upsertDm(conv);
          SO.space = 'home';
          SO.homeSection = 'dm';
          SO.activeDm = conv;
          SO.activeChannelId = conv.channel_id;
          SO.replyTo = SO.editingMsg = null;
          m.close();
          show('squads');
          renderAllSocial();
          loadChannelMessages(conv.channel_id);
          toast(`Created group “${dmTitle(conv)}”`, 'success');
        }
      } catch (e) { err.textContent = e.message; err.hidden = false; }
      finally { m.busy = false; }
    }
  }

  function openRenameGroupModal(dm) {
    const m = openModal({
      title: 'Rename Group Chat',
      body: `<div class="form-stack">
        <label><span>Group name</span><input class="field" id="mGn" value="${esc(dmTitle(dm))}" maxlength="64" autofocus></label>
        <p class="field-error" id="mErr" hidden></p>
      </div>`,
      actions: [{ label: 'Cancel' }, { label: 'Save', kind: 'primary', run: submit }],
    });
    const inp = $('#mGn', m.el), err = $('#mErr', m.el);
    inp.select();
    inp.addEventListener('keydown', e => { if (e.key === 'Enter') submit(); });
    async function submit() {
      const name = inp.value.trim();
      if (!name) { err.textContent = 'Enter a group name'; err.hidden = false; return; }
      m.busy = true;
      try {
        const updated = await call('updateGroupDm', { channelId: dm.channel_id, name });
        upsertDm(updated);
        m.close();
        renderSquadsView();
        toast('Group renamed', 'success');
      } catch (e) { err.textContent = e.message; err.hidden = false; }
      finally { m.busy = false; }
    }
  }

  function openAddGroupMemberModal(dm) {
    const existing = new Set((dm.members || []).map(u => u.username.toLowerCase()));
    const available = SO.friends.filter(f => f.status === 'accepted' && !existing.has(f.user.username.toLowerCase()));
    const m = openModal({
      title: `Add friend to ${dmTitle(dm)}`,
      body: `<div class="form-stack">
        <label><span>Friend's @username</span><input class="field" id="mGm" placeholder="username" maxlength="32" autofocus></label>
        ${available.length ? `<div class="pick-list">${available.map(f => `
          <button class="pick-row" type="button" data-quick-add="${esc(f.user.username)}">
            <span class="acct-av" style="background:${avatarColor(f.user.avatar_color)}">${avatarInner(f.user.display_name || f.user.username, f.user.avatar_url)}</span>
            <span class="pick-row-meta"><b>${esc(f.user.display_name || f.user.username)}</b><span>@${esc(f.user.username)}</span></span>
          </button>
        `).join('')}</div>` : ''}
        <p class="field-error" id="mErr" hidden></p>
      </div>`,
      actions: [{ label: 'Cancel' }, { label: 'Add', kind: 'primary', run: () => submit() }],
    });
    const inp = $('#mGm', m.el), err = $('#mErr', m.el);
    inp.addEventListener('keydown', e => { if (e.key === 'Enter') submit(); });
    for (const btn of $$('[data-quick-add]', m.el)) btn.addEventListener('click', () => submit(btn.dataset.quickAdd));
    async function submit(forced) {
      const username = (forced || inp.value).trim().replace(/^@/, '');
      if (!username) { err.textContent = 'Enter a username'; err.hidden = false; return; }
      m.busy = true;
      try {
        const updated = await call('addGroupMember', { channelId: dm.channel_id, username });
        upsertDm(updated);
        m.close();
        renderSquadsView();
        toast(`Added @${username} to group`, 'success');
      } catch (e) { err.textContent = e.message; err.hidden = false; }
      finally { m.busy = false; }
    }
  }

  async function leaveGroup(dm) {
    if (!await confirmDialog({ title: `Leave “${dmTitle(dm)}”?`, text: 'You will stop receiving messages and calls from this group.', confirm: 'Leave', danger: true })) return;
    try {
      await call('leaveGroupDm', { channelId: dm.channel_id });
      SO.dms = SO.dms.filter(d => d.channel_id !== dm.channel_id);
      if (SO.activeDm?.channel_id === dm.channel_id) { SO.activeDm = null; SO.homeSection = 'friends'; }
      renderAllSocial();
      toast('Left group chat', 'info');
    } catch (e) { toast(e.message, 'error'); }
  }

  async function closeDmConversation(dm) {
    if (!dm) return;
    if (dm.is_group) return leaveGroup(dm);
    try {
      await call('closeDm', { channelId: dm.channel_id });
      SO.dms = SO.dms.filter(d => d.channel_id !== dm.channel_id);
      SO.unread.delete(dm.channel_id);
      if (SO.activeDm?.channel_id === dm.channel_id) {
        SO.activeDm = null;
        SO.activeChannelId = null;
        SO.homeSection = 'friends';
      }
      renderAllSocial();
      toast(`Closed DM with ${dmTitle(dm)}`, 'info');
    } catch (e) { toast(e.message, 'error'); }
  }

  async function blockUserWithConfirm(user) {
    if (!user?.id || user.id === SO.user?.id) return;
    const label = user.display_name || user.username || 'this user';
    const ok = await confirmDialog({
      title: `Block ${label}?`,
      text: `Blocking @${user.username} will remove them from your friends list and stop them from messaging you, ringing you, or inviting you.`,
      confirm: 'Block',
      danger: true,
    });
    if (!ok) return;
    try {
      const blocked = await call('blockUser', { userId: user.id });
      if (!SO.blocked.some(u => u.id === blocked.id)) SO.blocked.unshift(blocked);
      SO.friends = SO.friends.filter(f => f.user.id !== user.id);
      renderAllSocial();
      toast(`Blocked @${blocked.username}`, 'info');
    } catch (e) { toast(e.message, 'error'); }
  }

  async function unblockUserById(userId, uname) {
    if (!userId) return;
    try {
      await call('unblockUser', { userId });
      SO.blocked = SO.blocked.filter(u => u.id !== userId);
      renderAllSocial();
      toast(`Unblocked ${uname ? '@' + uname : 'user'}`, 'success');
    } catch (e) { toast(e.message, 'error'); }
  }

  async function kickMemberWithConfirm(squadId, user) {
    if (!squadId || !user?.id) return;
    const label = user.display_name || user.username;
    const ok = await confirmDialog({
      title: `Kick ${label}?`,
      text: `@${user.username} will be removed from this server immediately.`,
      confirm: 'Kick',
      danger: true,
    });
    if (!ok) return;
    try {
      const detail = await call('kickSquadMember', { squadId, userId: user.id });
      if (SO.activeSquadId === squadId) SO.squadDetail = detail;
      const idx = SO.squads.findIndex(s => s.id === squadId);
      if (idx >= 0 && detail?.squad) SO.squads[idx] = detail.squad;
      renderAllSocial();
      toast(`Kicked @${user.username}`, 'info');
    } catch (e) { toast(e.message, 'error'); }
  }

  async function deleteServerWithConfirm(sq) {
    if (!sq?.id) return;
    const ok = await confirmDialog({
      title: `Delete “${sq.name}”?`,
      text: 'This permanently deletes the server, all its channels, albums, messages, and shared clips. This cannot be undone.',
      confirm: 'Delete Server',
      danger: true,
    });
    if (!ok) return;
    try {
      await call('deleteSquad', { squadId: sq.id });
      SO.squads = SO.squads.filter(s => s.id !== sq.id);
      if (SO.activeSquadId === sq.id) {
        SO.activeSquadId = SO.squads[0]?.id || null;
        SO.squadDetail = null;
        SO.squadClips = [];
        SO.space = 'home';
        SO.homeSection = 'friends';
      }
      renderAllSocial();
      toast(`Deleted “${sq.name}”`, 'info');
    } catch (e) { toast(e.message, 'error'); }
  }

  /* ============================================================
     Quick Switcher (Ctrl+K) & Rich User Profile Popout Card
     ============================================================ */
  function openQuickSwitcher() {
    if (!SO.user) return;
    const items = [];
    for (const dm of SO.dms) {
      const title = dmTitle(dm);
      const memberNames = dm.is_group
        ? (dm.members || []).map(u => `${u.display_name || ''} ${u.username || ''}`).join(' ')
        : (dm.peer?.username || '');
      items.push({
        key: `dm:${dm.channel_id}`,
        label: title,
        sub: dm.is_group ? `Group · ${dm.members?.length || 2} members` : `@${dm.peer?.username || ''}`,
        tag: dm.is_group ? 'Group' : 'DM',
        color: dm.is_group ? null : dm.peer?.avatar_color,
        avatarUrl: dm.is_group ? null : dm.peer?.avatar_url,
        iconName: dm.is_group ? 'users' : null,
        primary: (dm.is_group ? title : `${title} ${dm.peer?.username || ''}`).toLowerCase(),
        search: `${title} ${memberNames}`.toLowerCase(),
        run: () => {
          SO.space = 'home';
          SO.homeSection = 'dm';
          SO.activeDm = dm;
          SO.activeChannelId = dm.channel_id;
          SO.replyTo = SO.editingMsg = null;
          SO.chatSearch = '';
          SO.chatSearchResults = null;
          SO.showPins = false;
          SO.unread.delete(dm.channel_id);
          show('squads');
          renderAllSocial();
          loadChannelMessages(dm.channel_id);
        },
      });
    }
    const dmUserIds = new Set(SO.dms.filter(d => !d.is_group && d.peer).map(d => d.peer.id));
    for (const f of SO.friends.filter(x => x.status === 'accepted' && !dmUserIds.has(x.user.id))) {
      const u = f.user;
      items.push({
        key: `fr:${u.id}`,
        label: u.display_name || u.username,
        sub: `@${u.username} · ${statusLabel(userStatus(u))}`,
        tag: 'Friend',
        color: u.avatar_color,
        avatarUrl: u.avatar_url,
        search: `${u.display_name || ''} ${u.username}`.toLowerCase(),
        run: () => openDmByUsername(u.username, false),
      });
    }
    for (const sq of SO.squads) {
      items.push({
        key: `sq:${sq.id}`,
        label: sq.name,
        sub: `${plural(sq.member_count, 'member')} · ${plural(sq.clip_count, 'clip')}`,
        tag: 'Server',
        color: sq.icon_color,
        initials: initials2(sq.name),
        search: sq.name.toLowerCase(),
        run: () => {
          SO.space = 'squad';
          SO.activeSquadId = sq.id;
          SO.section = 'clips';
          SO.activeAlbumId = null;
          show('squads');
          loadSquadDetail(sq.id);
        },
      });
    }
    if (SO.squadDetail?.channels) {
      const sqName = SO.squadDetail.squad?.name || 'Server';
      for (const c of SO.squadDetail.channels) {
        items.push({
          key: `ch:${c.id}`,
          label: c.kind === 'voice' ? c.name : `#${c.name}`,
          sub: sqName,
          tag: c.kind === 'voice' ? 'Voice' : 'Channel',
          iconName: c.kind === 'voice' ? 'vol' : 'hash',
          search: `${c.name} ${sqName}`.toLowerCase(),
          run: () => {
            if (c.kind === 'voice') {
              call('joinVoice', { channelId: c.id, label: c.name, squadId: SO.squadDetail.squad.id }).then(applyVoiceState).catch(e => toast(e.message, 'error'));
            } else {
              SO.space = 'squad';
              SO.activeSquadId = SO.squadDetail.squad.id;
              SO.section = 'channel';
              SO.activeChannelId = c.id;
              SO.chatSearch = '';
              SO.chatSearchResults = null;
              SO.showPins = false;
              SO.unread.delete(c.id);
              show('squads');
              renderAllSocial();
              loadChannelMessages(c.id);
            }
          },
        });
      }
    }

    let selIdx = 0;
    let filtered = items;
    const m = openModal({
      title: 'Quick Switcher',
      body: `<div class="form-stack">
        <input class="field qs-input" id="qsIn" type="search" placeholder="Jump to a friend, DM, group, server, or channel…" spellcheck="false" autocomplete="off" autofocus>
        <div class="qs-list" id="qsList"></div>
      </div>`,
      actions: [{ label: 'Close' }],
    });
    const inp = $('#qsIn', m.el);
    const listEl = $('#qsList', m.el);

    const rankItem = (it, q) => {
      const lbl = it.label.toLowerCase().replace(/^#/, '');
      const pri = (it.primary || lbl).toLowerCase();
      if (lbl === q || pri.split(/\s+/).includes(q)) return 0;
      if (lbl.startsWith(q) || pri.split(/\s+/).some(w => w.startsWith(q))) return 1;
      if (pri.includes(q)) return 2;
      return 3;
    };

    const draw = () => {
      const q = inp.value.trim().toLowerCase().replace(/^[@#]/, '');
      filtered = q
        ? items.filter(it => it.search.includes(q)).sort((a, b) => rankItem(a, q) - rankItem(b, q))
        : items.slice(0, 12);
      selIdx = clamp(selIdx, 0, Math.max(0, filtered.length - 1));
      if (!filtered.length) {
        listEl.innerHTML = `<div class="sq-empty-note" style="padding:18px;text-align:center">No matches for “${esc(inp.value.trim())}”.</div>`;
        return;
      }
      listEl.innerHTML = filtered.map((it, idx) => `
        <button type="button" class="qs-row${idx === selIdx ? ' active' : ''}" data-qs-idx="${idx}">
          ${it.iconName ? icon(it.iconName)
            : `<span class="acct-av" style="background:${avatarColor(it.color)}">${it.initials ? esc(it.initials) : avatarInner(it.label, it.avatarUrl)}</span>`}
          <span class="qs-meta"><b>${esc(it.label)}</b><span>${esc(it.sub)}</span></span>
          <span class="qs-tag">${esc(it.tag)}</span>
        </button>
      `).join('');
    };
    draw();

    const activate = idx => {
      const it = filtered[idx];
      if (!it) return;
      m.close();
      it.run();
    };
    inp.addEventListener('input', () => { selIdx = 0; draw(); });
    inp.addEventListener('keydown', e => {
      if (e.key === 'ArrowDown') { e.preventDefault(); selIdx = Math.min(filtered.length - 1, selIdx + 1); draw(); }
      else if (e.key === 'ArrowUp') { e.preventDefault(); selIdx = Math.max(0, selIdx - 1); draw(); }
      else if (e.key === 'Enter' && filtered.length) { e.preventDefault(); activate(selIdx); }
    });
    listEl.addEventListener('click', e => {
      const row = e.target.closest('[data-qs-idx]');
      if (row) activate(+row.dataset.qsIdx);
    });
  }

  function openUserProfileModal(user, opts = {}) {
    if (!user) return;
    const isMe = SO.user && user.id === SO.user.id;
    const st = isMe ? SO.status : userStatus(user);
    const blocked = !isMe && isBlocked(user.id);
    const friendEntry = !isMe ? SO.friends.find(f => f.user.id === user.id) : null;
    const joinedStr = user.created_at ? new Date(user.created_at).toLocaleDateString(undefined, { month: 'short', day: 'numeric', year: 'numeric' }) : 'LiteClip member';
    const bannerColor = avatarColor(user.avatar_color);
    const name = user.display_name || user.username;

    const friendBtnHtml = isMe ? ''
      : blocked ? ''
      : friendEntry?.status === 'accepted'
        ? `<button type="button" class="btn btn-ghost" id="upRemoveFr">${icon('trash')}Remove Friend</button>`
        : friendEntry?.status === 'pending_incoming'
          ? `<button type="button" class="btn btn-success" id="upAcceptFr">${icon('check')}Accept Request</button>`
          : friendEntry?.status === 'pending_outgoing'
            ? `<button type="button" class="btn btn-ghost" disabled>Request Sent</button>`
            : `<button type="button" class="btn btn-primary" id="upAddFr">${icon('userPlus')}Add Friend</button>`;

    const m = openModal({
      title: isMe ? 'Your Profile' : name,
      body: `<div class="prof-card">
        <div class="prof-banner" style="background:linear-gradient(135deg, ${bannerColor}, color-mix(in srgb, ${bannerColor} 45%, #0e1016))"></div>
        <div class="prof-head">
          <div class="prof-av-lg">
            <span class="prof-av-lg-in" style="background:${bannerColor}">${avatarInner(name, user.avatar_url)}</span>
            <span class="dm-av-dot${st === 'online' ? ' on' : st === 'idle' ? ' idle' : st === 'dnd' ? ' dnd' : ''}"></span>
          </div>
          <div class="prof-ident">
            <h3>${esc(name)}</h3>
            <div class="prof-ident-sub">
              <span>@${esc(user.username)}</span>
              <span class="prof-status-pill ${esc(st)}"><i></i>${esc(statusLabel(st))}</span>
            </div>
          </div>
        </div>
        <div class="prof-meta-box">
          <b>LiteClip Member Since</b>
          <span>${esc(joinedStr)}</span>
        </div>
        ${!isMe && !blocked ? `
          <form class="prof-quick-msg" id="upQuickForm">
            <input class="field" id="upQuickIn" type="text" placeholder="Message @${esc(user.username)}…" autocomplete="off">
            <button class="btn btn-primary" type="submit">${icon('send')}Send</button>
          </form>
        ` : ''}
        <div class="prof-acts">
          ${isMe ? `<button type="button" class="btn btn-primary" id="upEditMe">${icon('pencil')}Edit Profile</button>` : `
            ${!blocked ? `<button type="button" class="btn" id="upCall">${icon('phone')}Call</button>` : ''}
            ${friendBtnHtml}
            <button type="button" class="btn btn-ghost" id="upCopy">${icon('copy')}Copy @username</button>
            <button type="button" class="btn ${blocked ? '' : 'btn-danger'}" id="upBlock">${icon('ban')}${blocked ? 'Unblock' : 'Block'}</button>
            ${opts.canKick && opts.squadId ? `<button type="button" class="btn btn-danger" id="upKick">${icon('logout')}Kick</button>` : ''}
          `}
        </div>
      </div>`,
      actions: [{ label: 'Close' }],
    });

    $('#upEditMe', m.el)?.addEventListener('click', () => { m.close(); openProfileModal(false); });
    $('#upCopy', m.el)?.addEventListener('click', () => call('copyText', { text: user.username }).then(() => toast('Username copied', 'success')));
    $('#upCall', m.el)?.addEventListener('click', () => { m.close(); openDmByUsername(user.username, true); });
    $('#upAddFr', m.el)?.addEventListener('click', async () => {
      try {
        const entry = await call('sendFriendRequest', { username: user.username });
        upsertFriend(entry);
        m.close();
        renderAllSocial();
        toast(`Friend request sent to @${entry.user.username}`, 'success');
      } catch (e) { toast(e.message, 'error'); }
    });
    $('#upAcceptFr', m.el)?.addEventListener('click', async () => {
      try {
        const entry = await call('acceptFriend', { userId: user.id });
        upsertFriend(entry);
        m.close();
        renderAllSocial();
        toast(`You and @${entry.user.username} are now friends!`, 'success');
      } catch (e) { toast(e.message, 'error'); }
    });
    $('#upRemoveFr', m.el)?.addEventListener('click', async () => {
      try {
        await call('removeFriend', { userId: user.id });
        SO.friends = SO.friends.filter(f => f.user.id !== user.id);
        m.close();
        renderAllSocial();
        toast(`Removed @${user.username}`, 'info');
      } catch (e) { toast(e.message, 'error'); }
    });
    $('#upBlock', m.el)?.addEventListener('click', () => {
      m.close();
      if (blocked) unblockUserById(user.id, user.username);
      else blockUserWithConfirm(user);
    });
    $('#upKick', m.el)?.addEventListener('click', () => {
      m.close();
      kickMemberWithConfirm(opts.squadId, user);
    });
    $('#upQuickForm', m.el)?.addEventListener('submit', async e => {
      e.preventDefault();
      const inp = $('#upQuickIn', m.el);
      const text = inp.value.trim();
      if (!text) return;
      m.busy = true;
      try {
        const dm = await call('createDm', { username: user.username });
        upsertDm(dm);
        const sent = await call('sendMessage', { channelId: dm.channel_id, content: text });
        pushMessage(sent);
        m.close();
        SO.space = 'home';
        SO.homeSection = 'dm';
        SO.activeDm = dm;
        SO.activeChannelId = dm.channel_id;
        show('squads');
        renderAllSocial();
        loadChannelMessages(dm.channel_id);
      } catch (err) { toast(err.message, 'error'); }
      finally { m.busy = false; }
    });
  }

  /* ============================================================
     Server, Channel, Album, Profile & Post-Clip Modals
     ============================================================ */
  function openCreateSquadModal() {
    let pickedColor = SERVER_COLORS[0];
    const m = openModal({
      title: 'Create Server (Squad)',
      body: `<div class="form-stack">
        <label><span>Server name</span><input class="field" id="mSqName" placeholder="e.g. Late Night Stack" maxlength="40" autofocus></label>
        <div style="font-size:12px;color:var(--text-2)">Server color</div>
        <div class="sq-swatches" id="mSqSwatches">
          ${SERVER_COLORS.map((c, i) => `<button type="button" class="sq-swatch${i === 0 ? ' on' : ''}" data-c="${c}" style="background:${c}" aria-label="${c}"></button>`).join('')}
        </div>
        <p class="field-error" id="mErr" hidden></p>
      </div>`,
      actions: [{ label: 'Cancel' }, { label: 'Create Server', kind: 'primary', run: submit }],
    });
    const inp = $('#mSqName', m.el), err = $('#mErr', m.el);
    $('#mSqSwatches', m.el).addEventListener('click', e => {
      const b = e.target.closest('.sq-swatch');
      if (!b) return;
      pickedColor = b.dataset.c;
      for (const s of $$('.sq-swatch', m.el)) s.classList.toggle('on', s === b);
    });
    inp.addEventListener('keydown', e => { if (e.key === 'Enter') submit(); });
    async function submit() {
      const name = inp.value.trim();
      if (!name) { err.textContent = 'Enter a server name'; err.hidden = false; return; }
      m.busy = true;
      try {
        const detail = await call('createSquad', { name, iconColor: pickedColor });
        SO.squads.push(detail.squad);
        SO.squadDetail = detail;
        SO.activeSquadId = detail.squad.id;
        SO.space = 'squad';
        SO.section = 'clips';
        SO.activeAlbumId = null;
        SO.squadClips = [];
        m.close();
        renderAllSocial();
        toast(`Created “${detail.squad.name}”`, 'success');
      } catch (e) { err.textContent = e.message; err.hidden = false; }
      finally { m.busy = false; }
    }
  }

  function openServerSettingsModal(sq) {
    let pickedColor = avatarColor(sq.icon_color);
    const isOwner = SO.user && sq.owner_id === SO.user.id;
    const m = openModal({
      title: `Server Settings — ${sq.name}`,
      body: `<div class="form-stack">
        <label><span>Server name</span><input class="field" id="msName" value="${esc(sq.name)}" maxlength="40" autofocus></label>
        <div style="font-size:12px;color:var(--text-2)">Icon color</div>
        <div class="sq-swatches" id="msSwatches">
          ${SERVER_COLORS.map(c => `<button type="button" class="sq-swatch${c.toLowerCase() === pickedColor.toLowerCase() ? ' on' : ''}" data-c="${c}" style="background:${c}" aria-label="${c}"></button>`).join('')}
        </div>
        <label><span>Invite code</span>
          <div class="link-field">
            <input class="field" id="msCode" readonly value="${esc(sq.invite_code)}">
            <button class="btn" type="button" id="msCopy">${icon('copy')}Copy</button>
            <button class="btn btn-ghost" type="button" id="msRegen">${icon('refresh')}New</button>
          </div>
        </label>
        ${isOwner ? `<div class="danger-zone">
          <span>Permanently delete this server and all its channels &amp; clips.</span>
          <button class="btn btn-danger" type="button" id="msDelete">${icon('trash')}Delete Server</button>
        </div>` : ''}
        <p class="field-error" id="mErr" hidden></p>
      </div>`,
      actions: [{ label: 'Cancel' }, { label: 'Save', kind: 'primary', run: submit }],
    });
    const inp = $('#msName', m.el), codeInp = $('#msCode', m.el), err = $('#mErr', m.el);
    $('#msSwatches', m.el).addEventListener('click', e => {
      const b = e.target.closest('.sq-swatch');
      if (!b) return;
      pickedColor = b.dataset.c;
      for (const s of $$('.sq-swatch', m.el)) s.classList.toggle('on', s === b);
    });
    $('#msCopy', m.el).addEventListener('click', () => call('copyText', { text: codeInp.value }).then(() => toast('Invite code copied', 'success')));
    $('#msRegen', m.el).addEventListener('click', async () => {
      try {
        const updated = await call('regenerateInvite', { squadId: sq.id });
        codeInp.value = updated.invite_code;
        applySquadUpdate(updated);
        toast('New invite code generated', 'success');
      } catch (e) { toast(e.message, 'error'); }
    });
    $('#msDelete', m.el)?.addEventListener('click', () => { m.close(); deleteServerWithConfirm(sq); });
    async function submit() {
      const name = inp.value.trim();
      if (!name) { err.textContent = 'Server name can’t be empty'; err.hidden = false; return; }
      m.busy = true;
      try {
        const updated = await call('updateSquad', { squadId: sq.id, name, iconColor: pickedColor });
        applySquadUpdate(updated);
        m.close();
        toast('Server updated', 'success');
      } catch (e) { err.textContent = e.message; err.hidden = false; }
      finally { m.busy = false; }
    }
  }

  function applySquadUpdate(sq) {
    const i = SO.squads.findIndex(s => s.id === sq.id);
    if (i >= 0) SO.squads[i] = sq;
    if (SO.squadDetail?.squad?.id === sq.id) SO.squadDetail.squad = sq;
    renderAllSocial();
  }

  function applyUserUpdate(user) {
    if (!user?.id) return;
    if (SO.user?.id === user.id) {
      SO.user = { ...SO.user, ...user };
      if (S.state) S.state.account = SO.user;
    }
    for (const f of SO.friends) {
      if (f.user.id === user.id) f.user = { ...f.user, ...user };
    }
    for (const dm of SO.dms) {
      if (dm.peer?.id === user.id) dm.peer = { ...dm.peer, ...user };
      for (let i = 0; i < (dm.members || []).length; i++) {
        if (dm.members[i].id === user.id) dm.members[i] = { ...dm.members[i], ...user };
      }
    }
    if (SO.squadDetail?.members) {
      for (const m of SO.squadDetail.members) {
        if (m.user.id === user.id) m.user = { ...m.user, ...user };
      }
    }
    for (const p of SO.voice.peers || []) {
      if (p.userId === user.id) {
        p.displayName = user.display_name;
        p.avatarColor = user.avatar_color;
        p.avatarUrl = user.avatar_url || null;
      }
    }
    for (const r of SO.voice.rooms || []) {
      for (const p of r.participants || []) {
        if (p.user_id === user.id) {
          p.display_name = user.display_name;
          p.avatar_color = user.avatar_color;
          p.avatar_url = user.avatar_url || null;
        }
      }
    }
    for (const list of SO.messages.values()) {
      for (const m of list) {
        if (m.author_id === user.id) {
          m.author_name = user.display_name;
          m.author_color = user.avatar_color;
          m.author_avatar_url = user.avatar_url || null;
        }
      }
    }
    renderAllSocial();
  }

  function openAvatarCropModal(file, onUploaded) {
    if (!file || !file.type.startsWith('image/')) {
      toast('Please select an image file (PNG, JPG, WebP, or GIF)', 'error');
      return;
    }
    if (file.size > 10 * 1024 * 1024) {
      toast('Image must be smaller than 10 MB', 'error');
      return;
    }
    const reader = new FileReader();
    reader.onload = () => {
      const img = new Image();
      img.onload = () => {
        const SIZE = 240;
        const MASK_INSET = 14;
        const CROP_R = (SIZE - MASK_INSET * 2) / 2;
        const baseScale = (CROP_R * 2) / Math.min(img.naturalWidth || 1, img.naturalHeight || 1);
        let zoom = 1;
        let ox = 0, oy = 0;

        const cm = openModal({
          title: 'Edit Profile Picture',
          body: `<div class="crop-wrap">
            <div class="crop-stage" id="cropStage">
              <canvas id="cropCanvas" width="${SIZE}" height="${SIZE}"></canvas>
              <div class="crop-mask"></div>
            </div>
            <label class="crop-zoom">
              <span>Zoom</span>
              <input type="range" id="cropZoom" min="1" max="3" step="0.02" value="1">
            </label>
            <p class="prof-av-hint">Drag to reposition · Scroll or slide to zoom</p>
            <p class="field-error" id="cropErr" hidden></p>
          </div>`,
          actions: [{ label: 'Cancel' }, { label: 'Apply', kind: 'primary', run: apply }],
        });

        const stageEl = $('#cropStage', cm.el);
        const canvas = $('#cropCanvas', cm.el);
        const ctx = canvas.getContext('2d');
        const zoomIn = $('#cropZoom', cm.el);
        const errEl = $('#cropErr', cm.el);

        const clampOffset = () => {
          const s = baseScale * zoom;
          const halfW = (img.naturalWidth * s) / 2;
          const halfH = (img.naturalHeight * s) / 2;
          const maxX = Math.max(0, halfW - CROP_R);
          const maxY = Math.max(0, halfH - CROP_R);
          ox = clamp(ox, -maxX, maxX);
          oy = clamp(oy, -maxY, maxY);
        };
        const draw = () => {
          clampOffset();
          ctx.clearRect(0, 0, SIZE, SIZE);
          const s = baseScale * zoom;
          const dw = img.naturalWidth * s;
          const dh = img.naturalHeight * s;
          ctx.imageSmoothingEnabled = true;
          ctx.imageSmoothingQuality = 'high';
          ctx.drawImage(img, SIZE / 2 - dw / 2 + ox, SIZE / 2 - dh / 2 + oy, dw, dh);
          zoomIn.style.setProperty('--p', `${((zoom - 1) / 2) * 100}%`);
        };
        draw();

        zoomIn.addEventListener('input', () => { zoom = clamp(+zoomIn.value, 1, 3); draw(); });
        stageEl.addEventListener('wheel', e => {
          e.preventDefault();
          zoom = clamp(zoom + (e.deltaY < 0 ? 0.1 : -0.1), 1, 3);
          zoomIn.value = String(zoom);
          draw();
        }, { passive: false });

        let drag = null;
        stageEl.addEventListener('pointerdown', e => {
          drag = { x: e.clientX, y: e.clientY, ox, oy };
          stageEl.classList.add('dragging');
          stageEl.setPointerCapture(e.pointerId);
        });
        stageEl.addEventListener('pointermove', e => {
          if (!drag) return;
          ox = drag.ox + (e.clientX - drag.x);
          oy = drag.oy + (e.clientY - drag.y);
          draw();
        });
        const endDrag = () => { drag = null; stageEl.classList.remove('dragging'); };
        stageEl.addEventListener('pointerup', endDrag);
        stageEl.addEventListener('pointercancel', endDrag);

        async function apply() {
          cm.busy = true;
          errEl.hidden = true;
          try {
            const OUT = 256;
            const outCanvas = document.createElement('canvas');
            outCanvas.width = OUT;
            outCanvas.height = OUT;
            const octx = outCanvas.getContext('2d');
            octx.imageSmoothingEnabled = true;
            octx.imageSmoothingQuality = 'high';
            const ratio = OUT / (CROP_R * 2);
            const s = baseScale * zoom * ratio;
            const dw = img.naturalWidth * s;
            const dh = img.naturalHeight * s;
            octx.drawImage(img, OUT / 2 - dw / 2 + ox * ratio, OUT / 2 - dh / 2 + oy * ratio, dw, dh);
            let dataUrl = outCanvas.toDataURL('image/webp', 0.9);
            let contentType = 'image/webp';
            if (!dataUrl.startsWith('data:image/webp')) {
              dataUrl = outCanvas.toDataURL('image/png');
              contentType = 'image/png';
            }
            const updated = await call('uploadAvatar', { dataBase64: dataUrl, contentType });
            applyUserUpdate(updated);
            cm.close();
            if (onUploaded) onUploaded(updated);
            toast('Profile picture updated!', 'success');
          } catch (e) {
            errEl.textContent = e.message;
            errEl.hidden = false;
          } finally {
            cm.busy = false;
          }
        }
      };
      img.onerror = () => toast('Could not read that image file', 'error');
      img.src = String(reader.result || '');
    };
    reader.readAsDataURL(file);
  }

  function openProfileModal(autoPickPhoto = false) {
    if (!SO.user) return;
    let pickedColor = avatarColor(SO.user.avatar_color);
    const m = openModal({
      title: 'Edit Profile',
      body: `<div class="form-stack">
        <div class="prof-av-row">
          <button type="button" class="prof-av-btn" id="mpAvBtn" style="background:${pickedColor}" title="Change profile picture">
            <span id="mpAvContent" style="width:100%;height:100%;display:grid;place-items:center">${avatarInner(SO.user.display_name || SO.user.username, SO.user.avatar_url)}</span>
            <span class="prof-av-ov">${icon('camera')}<span>Change</span></span>
          </button>
          <div class="prof-av-acts">
            <div class="prof-av-acts-row">
              <button type="button" class="btn btn-primary" id="mpUploadBtn">${icon('upload')}Upload Photo</button>
              <button type="button" class="btn btn-ghost" id="mpRemoveBtn"${SO.user.avatar_url ? '' : ' hidden'}>Remove</button>
            </div>
            <span class="prof-av-hint">PNG, JPG, WebP, or GIF · Cropped to a crisp circle</span>
          </div>
          <input type="file" id="mpFileIn" accept="image/png,image/jpeg,image/webp,image/gif" hidden>
        </div>
        <label><span>Display name</span><input class="field" id="mpName" value="${esc(SO.user.display_name || SO.user.username)}" maxlength="40" autofocus></label>
        <div style="font-size:12px;color:var(--text-2)">Accent &amp; fallback color</div>
        <div class="sq-swatches" id="mpSwatches">
          ${SERVER_COLORS.map(c => `<button type="button" class="sq-swatch${c.toLowerCase() === pickedColor.toLowerCase() ? ' on' : ''}" data-c="${c}" style="background:${c}" aria-label="${c}"></button>`).join('')}
        </div>
        <p class="field-error" id="mErr" hidden></p>
      </div>`,
      actions: [{ label: 'Cancel' }, { label: 'Save', kind: 'primary', run: submit }],
    });
    const inp = $('#mpName', m.el), err = $('#mErr', m.el);
    const avBtn = $('#mpAvBtn', m.el), avContent = $('#mpAvContent', m.el);
    const fileIn = $('#mpFileIn', m.el), rmBtn = $('#mpRemoveBtn', m.el);

    const refreshPreview = () => {
      avBtn.style.background = SO.user?.avatar_url ? '#14151a' : pickedColor;
      avContent.innerHTML = avatarInner(inp.value.trim() || SO.user.display_name || SO.user.username, SO.user?.avatar_url);
      if (rmBtn) rmBtn.hidden = !SO.user?.avatar_url;
    };

    const triggerPick = () => { fileIn.value = ''; fileIn.click(); };
    avBtn.addEventListener('click', triggerPick);
    $('#mpUploadBtn', m.el).addEventListener('click', triggerPick);
    fileIn.addEventListener('change', () => {
      const f = fileIn.files?.[0];
      if (f) openAvatarCropModal(f, () => refreshPreview());
    });
    rmBtn?.addEventListener('click', async () => {
      m.busy = true;
      try {
        const updated = await call('removeAvatar');
        applyUserUpdate(updated);
        refreshPreview();
        toast('Profile picture removed', 'info');
      } catch (e) { err.textContent = e.message; err.hidden = false; }
      finally { m.busy = false; }
    });
    inp.addEventListener('input', refreshPreview);
    $('#mpSwatches', m.el).addEventListener('click', e => {
      const b = e.target.closest('.sq-swatch');
      if (!b) return;
      pickedColor = b.dataset.c;
      for (const s of $$('.sq-swatch', m.el)) s.classList.toggle('on', s === b);
      refreshPreview();
    });
    if (autoPickPhoto) setTimeout(triggerPick, 40);

    async function submit() {
      const displayName = inp.value.trim();
      if (!displayName) { err.textContent = 'Display name can’t be empty'; err.hidden = false; return; }
      m.busy = true;
      try {
        const updated = await call('updateProfile', { displayName, avatarColor: pickedColor });
        applyUserUpdate(updated);
        m.close();
        toast('Profile updated', 'success');
      } catch (e) { err.textContent = e.message; err.hidden = false; }
      finally { m.busy = false; }
    }
  }

  function openJoinSquadModal() {
    const m = openModal({
      title: 'Join Server',
      body: `<div class="form-stack">
        <label><span>Invite code</span><input class="field" id="mSqCode" placeholder="Paste server invite code" maxlength="32" autofocus></label>
        <p class="field-error" id="mErr" hidden></p>
      </div>`,
      actions: [{ label: 'Cancel' }, { label: 'Join', kind: 'primary', run: submit }],
    });
    const inp = $('#mSqCode', m.el), err = $('#mErr', m.el);
    inp.addEventListener('keydown', e => { if (e.key === 'Enter') submit(); });
    async function submit() {
      const code = inp.value.trim();
      if (!code) { err.textContent = 'Paste an invite code'; err.hidden = false; return; }
      m.busy = true;
      try {
        const detail = await call('joinSquad', { inviteCode: code });
        if (!SO.squads.some(s => s.id === detail.squad.id)) SO.squads.push(detail.squad);
        SO.squadDetail = detail;
        SO.activeSquadId = detail.squad.id;
        SO.space = 'squad';
        SO.section = 'clips';
        SO.activeAlbumId = null;
        m.close();
        await loadSquadClips();
        renderAllSocial();
        toast(`Joined “${detail.squad.name}”`, 'success');
      } catch (e) { err.textContent = e.message; err.hidden = false; }
      finally { m.busy = false; }
    }
  }

  function openInviteMemberModal() {
    const sq = SO.squadDetail?.squad;
    if (!sq) return;
    const existing = new Set((SO.squadDetail?.members || []).map(m => m.user.username.toLowerCase()));
    const available = SO.friends.filter(f => f.status === 'accepted' && !existing.has(f.user.username.toLowerCase()));
    const m = openModal({
      title: `Invite to ${sq.name}`,
      body: `<div class="form-stack">
        <label><span>Add friend by @username or display name</span><input class="field" id="mInvUser" placeholder="username" maxlength="32" autofocus></label>
        ${available.length ? `<div class="pick-list">${available.map(f => `
          <button class="pick-row" type="button" data-quick-inv="${esc(f.user.username)}">
            <span class="acct-av" style="background:${avatarColor(f.user.avatar_color)}">${avatarInner(f.user.display_name || f.user.username, f.user.avatar_url)}</span>
            <span class="pick-row-meta"><b>${esc(f.user.display_name || f.user.username)}</b><span>@${esc(f.user.username)}</span></span>
          </button>
        `).join('')}</div>` : ''}
        <div class="link-field" style="margin-top:4px">
          <input class="field" readonly value="${esc(sq.invite_code)}" aria-label="Invite code">
          <button class="btn" type="button" id="mCopyInv">${icon('copy')}Copy code</button>
        </div>
        <p class="field-error" id="mErr" hidden></p>
      </div>`,
      actions: [{ label: 'Close' }, { label: 'Add to Server', kind: 'primary', run: () => submit() }],
    });
    const inp = $('#mInvUser', m.el), err = $('#mErr', m.el);
    $('#mCopyInv', m.el).addEventListener('click', () => call('copyText', { text: sq.invite_code }).then(() => toast('Invite code copied', 'success')));
    inp.addEventListener('keydown', e => { if (e.key === 'Enter') submit(); });
    for (const btn of $$('[data-quick-inv]', m.el)) btn.addEventListener('click', () => submit(btn.dataset.quickInv));
    async function submit(forced) {
      const username = (forced || inp.value).trim().replace(/^@/, '');
      if (!username) { err.textContent = 'Enter a username'; err.hidden = false; return; }
      m.busy = true;
      try {
        SO.squadDetail = await call('inviteSquadMember', { squadId: sq.id, username });
        m.close();
        renderAllSocial();
        toast(`Added @${username} to ${sq.name}`, 'success');
      } catch (e) { err.textContent = e.message; err.hidden = false; }
      finally { m.busy = false; }
    }
  }

  function openCreateAlbumModal() {
    if (!SO.activeSquadId) return;
    const m = openModal({
      title: 'Create Album',
      body: `<div class="form-stack">
        <label><span>Album name</span><input class="field" id="mAlbName" placeholder="e.g. Best Clutches 2026" maxlength="48" autofocus></label>
        <label><span>Description (optional)</span><input class="field" id="mAlbDesc" placeholder="What goes in this album?" maxlength="140"></label>
        <p class="field-error" id="mErr" hidden></p>
      </div>`,
      actions: [{ label: 'Cancel' }, { label: 'Create album', kind: 'primary', run: submit }],
    });
    const inp = $('#mAlbName', m.el), desc = $('#mAlbDesc', m.el), err = $('#mErr', m.el);
    inp.addEventListener('keydown', e => { if (e.key === 'Enter') submit(); });
    async function submit() {
      const name = inp.value.trim();
      if (!name) { err.textContent = 'Enter an album name'; err.hidden = false; return; }
      m.busy = true;
      try {
        const alb = await call('createAlbum', { squadId: SO.activeSquadId, name, description: desc.value.trim() });
        SO.squadDetail?.albums?.push(alb);
        SO.section = 'clips';
        SO.activeAlbumId = alb.id;
        m.close();
        await loadSquadClips();
        renderContextRail();
        toast(`Created album “${alb.name}”`, 'success');
      } catch (e) { err.textContent = e.message; err.hidden = false; }
      finally { m.busy = false; }
    }
  }

  function openCreateChannelModal(kind) {
    if (!SO.activeSquadId) return;
    const m = openModal({
      title: kind === 'voice' ? 'Create Voice Channel' : 'Create Text Channel',
      body: `<div class="form-stack">
        <label><span>Channel name</span><input class="field" id="mChName" placeholder="${kind === 'voice' ? 'e.g. Ranked Comms' : 'e.g. highlights'}" maxlength="32" autofocus></label>
        <p class="field-error" id="mErr" hidden></p>
      </div>`,
      actions: [{ label: 'Cancel' }, { label: 'Create', kind: 'primary', run: submit }],
    });
    const inp = $('#mChName', m.el), err = $('#mErr', m.el);
    inp.addEventListener('keydown', e => { if (e.key === 'Enter') submit(); });
    async function submit() {
      const name = inp.value.trim();
      if (!name) { err.textContent = 'Enter a channel name'; err.hidden = false; return; }
      m.busy = true;
      try {
        const ch = await call('createChannel', { squadId: SO.activeSquadId, name, kind });
        SO.squadDetail?.channels?.push(ch);
        m.close();
        renderContextRail();
        toast(`Created ${kind === 'voice' ? 'voice' : '#' + ch.name} channel`, 'success');
      } catch (e) { err.textContent = e.message; err.hidden = false; }
      finally { m.busy = false; }
    }
  }

  function openRenameChannelModal(channelId, curName) {
    const m = openModal({
      title: 'Rename Channel',
      body: `<div class="form-stack">
        <label><span>Channel name</span><input class="field" id="mRch" value="${esc(curName)}" maxlength="32" autofocus></label>
        <p class="field-error" id="mErr" hidden></p>
      </div>`,
      actions: [{ label: 'Cancel' }, { label: 'Save', kind: 'primary', run: submit }],
    });
    const inp = $('#mRch', m.el), err = $('#mErr', m.el);
    inp.select();
    inp.addEventListener('keydown', e => { if (e.key === 'Enter') submit(); });
    async function submit() {
      const name = inp.value.trim();
      if (!name) { err.textContent = 'Enter a channel name'; err.hidden = false; return; }
      m.busy = true;
      try {
        const updated = await call('renameChannel', { squadId: SO.activeSquadId, channelId, name });
        const list = SO.squadDetail?.channels || [];
        const i = list.findIndex(c => c.id === channelId);
        if (i >= 0) list[i] = updated;
        m.close();
        renderSquadsView();
        toast('Channel renamed', 'success');
      } catch (e) { err.textContent = e.message; err.hidden = false; }
      finally { m.busy = false; }
    }
  }

  function openPickLocalClipModal() {
    const recent = S.clips.slice().sort((a, b) => b.created - a.created).slice(0, 12);
    if (!recent.length) { toast('Record or import a local clip first', 'info'); return; }
    const m = openModal({
      title: 'Choose a clip to post',
      cls: 'wide',
      body: `<div class="set-card" style="max-height:360px;overflow-y:auto">
        ${recent.map(c => `
          <button class="friend-row" style="width:100%;text-align:left" data-pick-local="${esc(c.id)}">
            <div class="chat-embed-thumb" style="width:84px">${c.thumb ? `<img src="${esc(c.thumb)}" alt="">` : icon('film')}</div>
            <div class="friend-info"><b>${esc(c.title)}</b><span>${esc([c.game, c.duration ? fmtDur(c.duration) : '', fmtSize(c.size)].filter(Boolean).join(' · '))}</span></div>
          </button>
        `).join('')}
      </div>`,
      actions: [{ label: 'Cancel' }],
    });
    m.el.addEventListener('click', e => {
      const btn = e.target.closest('[data-pick-local]');
      if (!btn) return;
      const c = S.clips.find(x => x.id === btn.dataset.pickLocal);
      m.close();
      if (c) openPostClipModal(c, null);
    });
  }

  function openShareLocalClipToChannelModal(channelId, channelLabel, isDm) {
    if (!S.clips.length) { toast('Record or add a clip first in Clips', 'info'); return; }
    const sorted = S.clips.slice().sort((a, b) => b.created - a.created).slice(0, 30);
    const m = openModal({
      title: `Share Clip to ${channelLabel}`,
      cls: 'wide',
      body: `<div class="pick-list">
        ${sorted.map(c => `
          <button class="pick-row" data-pick-ch-clip="${esc(c.id)}">
            <div class="chat-embed-thumb" style="width:84px">${c.thumb ? `<img src="${esc(c.thumb)}" alt="">` : icon('film')}</div>
            <div class="friend-info"><b>${esc(c.title)}</b><span>${esc([c.game, c.duration ? fmtDur(c.duration) : '', fmtSize(c.size)].filter(Boolean).join(' · '))}</span></div>
          </button>
        `).join('')}
      </div>`,
      actions: [{ label: 'Cancel' }],
    });
    m.el.addEventListener('click', async e => {
      const btn = e.target.closest('[data-pick-ch-clip]');
      if (!btn) return;
      const clip = S.clips.find(x => x.id === btn.dataset.pickChClip);
      m.close();
      if (!clip) return;
      try {
        await flushAudioMix();
        toast(`Uploading “${clip.title}”…`, 'info');
        const msg = await runJob('squadUpload', clip.id, 'postClipToChannel', {
          clipId: clip.id,
          channelId,
          content: clip.title,
          replyToId: SO.replyTo?.id,
        }, { text: `Sharing to ${channelLabel}…` });
        SO.replyTo = null;
        if (msg) {
          pushMessage(msg);
          if (S.view === 'squads' && activeChannel() === channelId) renderSquadStage(true);
        }
        toast(`Shared clip to ${channelLabel}!`, 'success');
      } catch (err) { toast('Upload failed: ' + err.message, 'error'); }
    });
  }

  async function openPostClipModal(clip, trim) {
    if (!SO.user) { toast('Sign in to share clips', 'info'); navigateTo('squads'); return; }
    if (!SO.squads.length && !SO.dms.length) await loadSocialData();
    if (!SO.squads.length && !SO.dms.length) {
      toast('Start a Group Chat, DM, or Server first', 'info');
      navigateTo('squads');
      return;
    }

    const defaultDest = SO.space === 'home' && SO.activeDm?.channel_id
      ? `dm:${SO.activeDm.channel_id}`
      : SO.activeSquadId
        ? `sq:${SO.activeSquadId}`
        : SO.dms.length
          ? `dm:${SO.dms[0].channel_id}`
          : `sq:${SO.squads[0].id}`;

    const initSquadId = defaultDest.startsWith('sq:') ? defaultDest.slice(3) : (SO.squads[0]?.id || null);
    let detail = initSquadId
      ? (SO.squadDetail?.squad?.id === initSquadId ? SO.squadDetail : await call('getSquad', { squadId: initSquadId }).catch(() => null))
      : null;

    const dmOpts = SO.dms.map(d => {
      const val = `dm:${d.channel_id}`;
      const label = d.is_group ? `${dmTitle(d)} (Group · ${(d.members || []).length})` : dmTitle(d);
      return `<option value="${esc(val)}"${val === defaultDest ? ' selected' : ''}>${esc(label)}</option>`;
    }).join('');
    const sqOpts = SO.squads.map(s => {
      const val = `sq:${s.id}`;
      return `<option value="${esc(val)}"${val === defaultDest ? ' selected' : ''}>${esc(s.name)}</option>`;
    }).join('');

    const m = openModal({
      title: 'Share Clip',
      cls: 'wide',
      body: `<div class="form-stack">
        <label><span>Title / Caption</span><input class="field" id="pcTitle" value="${esc(clip.title)}" maxlength="96" autofocus></label>
        <label><span>Destination</span><select class="field" id="pcDest">
          ${dmOpts ? `<optgroup label="Group Chats &amp; Direct Messages">${dmOpts}</optgroup>` : ''}
          ${sqOpts ? `<optgroup label="Servers (Squads)">${sqOpts}</optgroup>` : ''}
        </select></label>
        <label id="pcAlbumWrap"><span>Album (optional)</span><select class="field" id="pcAlbum"></select></label>
        <label id="pcChannelWrap"><span>Also post in text channel (optional)</span><select class="field" id="pcChannel"></select></label>
        ${trim ? `<p class="muted" style="font-size:12px">Will upload your selected trim (${fmtDur(trim.start)} – ${fmtDur(trim.end)}).</p>` : ''}
        <p class="field-error" id="pcErr" hidden></p>
      </div>`,
      actions: [{ label: 'Cancel' }, { label: 'Share clip', kind: 'primary', run: submit }],
    });

    const destSel = $('#pcDest', m.el);
    const albWrap = $('#pcAlbumWrap', m.el);
    const chWrap = $('#pcChannelWrap', m.el);

    const fillSubSelects = d => {
      const albSel = $('#pcAlbum', m.el), chSel = $('#pcChannel', m.el);
      const albs = d?.albums || [], chs = (d?.channels || []).filter(c => c.kind === 'text');
      albSel.innerHTML = `<option value="">None (All Clips)</option>${albs.map(a => `<option value="${esc(a.id)}"${a.id === SO.activeAlbumId ? ' selected' : ''}>${esc(a.name)}</option>`).join('')}`;
      chSel.innerHTML = `<option value="">Don't post to chat</option>${chs.map(c => `<option value="${esc(c.id)}">#${esc(c.name)}</option>`).join('')}`;
    };
    const syncDestMode = async () => {
      const val = destSel.value || '';
      const isSq = val.startsWith('sq:');
      albWrap.hidden = !isSq;
      chWrap.hidden = !isSq;
      if (isSq) {
        const sqId = val.slice(3);
        if (detail?.squad?.id !== sqId) {
          detail = await call('getSquad', { squadId: sqId }).catch(() => null);
        }
        fillSubSelects(detail);
      }
    };
    fillSubSelects(detail);
    syncDestMode();
    destSel.addEventListener('change', syncDestMode);

    async function submit() {
      const title = $('#pcTitle', m.el).value.trim() || clip.title;
      const dest = destSel.value || '';
      m.close();
      try {
        await flushAudioMix();
        if (dest.startsWith('dm:')) {
          const channelId = dest.slice(3);
          const dm = SO.dms.find(d => d.channel_id === channelId);
          const targetName = dm ? dmTitle(dm) : 'chat';
          const msg = await runJob('squadUpload', clip.id, 'postClipToChannel', {
            clipId: clip.id,
            channelId,
            content: title,
            start: trim?.start ?? 0,
            end: trim?.end ?? 0,
          }, { text: `Sharing to ${targetName}…` });
          if (msg) {
            pushMessage(msg);
            if (S.view === 'squads' && activeChannel() === channelId) renderSquadStage(true);
          }
          toast(`Shared clip to ${targetName}!`, 'success');
        } else if (dest.startsWith('sq:')) {
          const squadId = dest.slice(3);
          const albumId = $('#pcAlbum', m.el).value || undefined;
          const channelId = $('#pcChannel', m.el).value || undefined;
          const uploaded = await runJob('squadUpload', clip.id, 'postClipToSquad', {
            clipId: clip.id, squadId, albumId, channelId, title,
            start: trim?.start ?? 0, end: trim?.end ?? 0,
          }, { text: 'Posting to Squad…' });
          if (SO.activeSquadId === squadId) {
            SO.squadClips.unshift(uploaded);
            if (S.view === 'squads' && SO.space === 'squad' && SO.section === 'clips') renderSquadStage();
          }
          toast('Posted clip to Squad!', 'success');
        }
      } catch (e) { toast('Upload failed: ' + e.message, 'error'); }
    }
  }

  /* ============================================================
     Settings Extensions (Voice Devices, Account, Auto-Updater)
     ============================================================ */
  async function loadAudioDevices() {
    if (SO.loadedDevices) return;
    SO.loadedDevices = true;
    try {
      const d = await call('listAudioDevices');
      SO.audioDevices = { inputs: d?.inputs || [], outputs: d?.outputs || [] };
      if (S.view === 'settings') renderSettings();
    } catch {}
  }

  const inputDevOpts = () => [['', 'System default'], ...SO.audioDevices.inputs.map(n => [n, n])];
  const outputDevOpts = () => [['', 'System default'], ...SO.audioDevices.outputs.map(n => [n, n])];

  dropdown(E.voiceInputBtn, inputDevOpts, () => SET.draft?.voiceInputDevice ?? '', v => { SET.draft.voiceInputDevice = v; renderSettings(); });
  dropdown(E.voiceOutputBtn, outputDevOpts, () => SET.draft?.voiceOutputDevice ?? '', v => { SET.draft.voiceOutputDevice = v; renderSettings(); });

  E.voicePttKey.addEventListener('input', () => { if (SET.draft) { SET.draft.voicePttKey = E.voicePttKey.value.trim() || 'V'; renderSettings(); } });
  E.voiceInGain?.addEventListener('input', () => { if (SET.draft) { SET.draft.voiceInputGain = clamp(+E.voiceInGain.value, 0, 2); renderSettings(); } });
  E.voiceOutVol.addEventListener('input', () => { if (SET.draft) { SET.draft.voiceOutputVolume = clamp(+E.voiceOutVol.value, 0, 2); renderSettings(); } });
  E.setServerUrl.addEventListener('input', () => { if (SET.draft) { SET.draft.serverUrl = E.setServerUrl.value.trim(); renderSettings(); } });
  E.setAccountBtn.addEventListener('click', () => { if (SO.user) signOut(); else navigateTo('squads'); });
  E.checkUpdateBtn.addEventListener('click', () => {
    if (S.state?.update && !S.state.update.installing) call('installUpdate').catch(e => toast(e.message, 'error'));
    else call('checkUpdate').catch(e => toast(e.message, 'error'));
  });

  function renderSocialSettings(d, st) {
    loadAudioDevices();
    setDropLabel(E.voiceInputBtn, inputDevOpts(), d.voiceInputDevice ?? '', d.voiceInputDevice || 'System default');
    setDropLabel(E.voiceOutputBtn, outputDevOpts(), d.voiceOutputDevice ?? '', d.voiceOutputDevice || 'System default');
    E.pttKeyRow.hidden = !d.voicePushToTalk;
    if (document.activeElement !== E.voicePttKey) E.voicePttKey.value = d.voicePttKey || 'V';
    if (E.voiceInGain) {
      const ig = clamp(+(d.voiceInputGain ?? 1), 0, 2);
      if (document.activeElement !== E.voiceInGain) E.voiceInGain.value = ig;
      E.voiceInGain.style.setProperty('--p', `${clamp(ig / 2, 0, 1) * 100}%`);
      E.voiceInGainText.textContent = `${Math.round(ig * 100)}%`;
    }
    const vv = clamp(+(d.voiceOutputVolume ?? 1), 0, 2);
    if (document.activeElement !== E.voiceOutVol) E.voiceOutVol.value = vv;
    E.voiceOutVol.style.setProperty('--p', `${clamp(vv / 2, 0, 1) * 100}%`);
    E.voiceOutVolText.textContent = `${Math.round(vv * 100)}%`;

    if (document.activeElement !== E.setServerUrl) E.setServerUrl.value = d.serverUrl || 'https://liteclip.labeltranslator.com';
    if (SO.user) {
      E.setAccountTitle.textContent = `${SO.user.display_name || SO.user.username} (@${SO.user.username})`;
      E.setAccountSub.textContent = st?.wsConnected ? 'Connected to LiteClip Server' : 'Signed in';
      E.setAccountBtn.textContent = 'Sign out';
      E.setAccountBtn.className = 'btn';
    } else {
      E.setAccountTitle.textContent = 'Not signed in';
      E.setAccountSub.textContent = 'Sign in to share clips to Squads, chat, and talk in voice.';
      E.setAccountBtn.textContent = 'Sign in';
      E.setAccountBtn.className = 'btn btn-primary';
    }

    const upd = st?.update;
    if (upd) {
      E.aboutUpdateText.textContent = upd.installing ? (upd.progressText || 'Installing update…') : `LiteClip v${upd.version} is ready to install.`;
      E.checkUpdateBtn.textContent = upd.installing ? 'Updating…' : `Update to v${upd.version}`;
      E.checkUpdateBtn.className = 'btn btn-primary';
      E.checkUpdateBtn.disabled = !!upd.installing;
    } else {
      E.aboutUpdateText.textContent = 'Updates install automatically from GitHub Releases.';
      E.checkUpdateBtn.textContent = 'Check for updates';
      E.checkUpdateBtn.className = 'btn';
      E.checkUpdateBtn.disabled = false;
    }
  }

  /* ============================================================
     Real-Time Events & Hooks from app.js
     ============================================================ */
  function applyVoiceState(vs) {
    if (!vs) return;
    SO.voice = vs;
    syncCallRingingFromVoice();
    if (SO.incomingCall && vs.connected && vs.channelId === SO.incomingCall.channel_id) stopRinging();
    if (SO.incomingCall) {
      const n = voiceParticipantsFor(SO.incomingCall.channel_id).length;
      if (n > 0) SO.incomingCallSawParticipants = true;
      else if (SO.incomingCallSawParticipants || Date.now() - SO.incomingCallAt > 2500) stopRinging();
    }
    renderSidebarSocial();
    renderIncomingCall();
    if (S.view === 'squads') {
      renderServerStrip();
      renderContextRail();
      if (SO.space === 'home' && SO.homeSection === 'dm') renderSquadStage(false);
    }
  }

  function renderAllSocial() {
    renderSidebarSocial();
    if (S.view === 'squads') renderSquadsView();
  }

  window.__socialOpenHome = section => {
    SO.space = 'home';
    if (section) SO.homeSection = section;
  };

  window.__socialOnState = st => {
    if (st.account !== undefined) {
      const prevId = SO.user?.id || null;
      SO.user = st.account || null;
      if (SO.user && (!SO.initialDataLoaded || prevId !== SO.user.id)) loadSocialData();
    }
    if (st.voice) SO.voice = st.voice;
    if (st.incomingCall && (!SO.incomingCall || SO.incomingCall.channel_id !== st.incomingCall.channel_id)) {
      startRinging(st.incomingCall);
    }
    renderSidebarSocial();
  };
  call('setPresenceStatus', { status: SO.status }).catch(() => {});

  window.__socialOnView = view => {
    if (view === 'squads' && !SO.user) refreshServerHealth();
    if (view === 'squads') {
      if (SO.user && !SO.initialDataLoaded) loadSocialData();
      renderSquadsView();
    } else if (view === 'settings') {
      loadAudioDevices();
    }
    renderIncomingCall();
  };

  window.__socialOnEvent = (event, data) => {
    if (event === 'authChanged') {
      const prevId = SO.user?.id || null;
      SO.user = data?.user || null;
      if (SO.user && (!SO.initialDataLoaded || prevId !== SO.user.id)) loadSocialData();
      renderAllSocial();
    } else if (event === 'voiceState') {
      applyVoiceState(data);
    } else if (event === 'wsStatus') {
      if (S.state) S.state.wsConnected = !!data?.connected;
      renderSidebarSocial();
    } else if (event === 'wsEvent' && data) {
      handleWsEvent(data);
    }
  };

  function handleWsEvent(ev) {
    switch (ev.type) {
      case 'message_created': {
        const msg = ev.message;
        if (!msg) break;
        pushMessage(msg);
        const isKnownSquadCh = (SO.squadDetail?.channels || []).some(c => c.id === msg.channel_id);
        const isKnownDm = SO.dms.some(d => d.channel_id === msg.channel_id);
        if (!isKnownSquadCh && !isKnownDm && !isBlocked(msg.author_id)) {
          call('listDms').then(dms => { if (Array.isArray(dms)) { SO.dms = dms; renderAllSocial(); } }).catch(() => {});
        }
        if (S.view === 'squads' && activeChannel() === msg.channel_id) {
          renderSquadStage(true);
        } else if (msg.author_id !== SO.user?.id && !isBlocked(msg.author_id) && !isChannelMuted(msg.channel_id)) {
          SO.unread.add(msg.channel_id);
          renderAllSocial();
        }
        break;
      }
      case 'message_updated': {
        if (!ev.message) break;
        replaceMessage(ev.message);
        if (S.view === 'squads' && activeChannel() === ev.message.channel_id) renderSquadStage(false);
        break;
      }
      case 'message_deleted': {
        removeMessageById(ev.channel_id, ev.message_id);
        if (S.view === 'squads' && activeChannel() === ev.channel_id) renderSquadStage(false);
        break;
      }
      case 'message_reactions_updated': {
        const list = SO.messages.get(ev.channel_id);
        const target = list?.find(x => x.id === ev.message_id);
        if (target && Array.isArray(ev.reactions)) {
          // Preserve my local reacted_by_me flags from existing message reactions
          const mine = new Set((target.reactions || []).filter(r => r.reacted_by_me).map(r => r.emoji));
          target.reactions = ev.reactions.map(r => ({ ...r, reacted_by_me: mine.has(r.emoji) }));
          if (S.view === 'squads' && activeChannel() === ev.channel_id) renderSquadStage(false);
        }
        break;
      }
      case 'typing': {
        if (!ev.channel_id || ev.user_id === SO.user?.id) break;
        let map = SO.typing.get(ev.channel_id);
        if (!map) SO.typing.set(ev.channel_id, map = new Map());
        map.set(ev.user_id, { name: ev.display_name || 'Someone', until: Date.now() + 4200 });
        if (S.view === 'squads' && activeChannel() === ev.channel_id) refreshTypingDom();
        setTimeout(refreshTypingDom, 4300);
        break;
      }
      case 'incoming_call': {
        if (ev.channel_id) {
          const dm = SO.dms.find(d => d.channel_id === ev.channel_id);
          const ringIds = [];
          if (SO.user?.id) ringIds.push(SO.user.id);
          if (dm?.is_group) {
            for (const u of (dm.members || [])) {
              if (u && u.id !== ev.caller?.id && u.online) ringIds.push(u.id);
            }
          }
          startCallRinging(ev.channel_id, ringIds);
        }
        startRinging(ev);
        break;
      }
      case 'call_declined': {
        if (ev.channel_id && ev.user_id) {
          const ring = SO.callRinging.get(ev.channel_id);
          if (ring) {
            ring.ids.delete(ev.user_id);
            if (!ring.ids.size) clearCallRinging(ev.channel_id);
            if (S.view === 'squads' && activeChannel() === ev.channel_id) renderSquadStage(false);
          }
        }
        if (SO.voice.connected && SO.voice.channelId === ev.channel_id) {
          toast(`${ev.display_name || 'Friend'} declined the call`, 'info');
        }
        break;
      }
      case 'group_updated': {
        if (ev.conversation) {
          upsertDm(ev.conversation);
          renderAllSocial();
        }
        break;
      }
      case 'squad_updated': {
        if (ev.squad) applySquadUpdate(ev.squad);
        break;
      }
      case 'squad_removed': {
        const sid = ev.squad_id;
        if (!sid) break;
        SO.squads = SO.squads.filter(s => s.id !== sid);
        if (SO.activeSquadId === sid) {
          SO.activeSquadId = SO.squads[0]?.id || null;
          SO.squadDetail = null;
          SO.squadClips = [];
          SO.space = 'home';
          SO.homeSection = 'friends';
        }
        renderAllSocial();
        break;
      }
      case 'clip_posted': {
        if (ev.squad_id === SO.activeSquadId && ev.clip && !SO.squadClips.some(c => c.id === ev.clip.id)) {
          SO.squadClips.unshift(ev.clip);
          if (S.view === 'squads' && SO.space === 'squad' && SO.section === 'clips') renderSquadStage();
        }
        break;
      }
      case 'album_updated': {
        if (ev.squad_id === SO.activeSquadId && SO.squadDetail) {
          const i = SO.squadDetail.albums.findIndex(a => a.id === ev.album.id);
          if (i >= 0) SO.squadDetail.albums[i] = ev.album;
          else SO.squadDetail.albums.push(ev.album);
          if (S.view === 'squads') renderContextRail();
        }
        break;
      }
      case 'presence_updated': {
        const online = !!ev.online;
        const st = ev.status || (online ? 'online' : 'offline');
        for (const f of SO.friends) if (f.user.id === ev.user_id) { f.user.online = online; f.user.status = st; }
        for (const dm of SO.dms) {
          if (dm.peer?.id === ev.user_id) { dm.peer.online = online; dm.peer.status = st; }
          for (const m of dm.members || []) if (m.id === ev.user_id) { m.online = online; m.status = st; }
        }
        if (SO.squadDetail?.members) {
          for (const m of SO.squadDetail.members) if (m.user.id === ev.user_id) { m.user.online = online; m.user.status = st; }
        }
        if (S.view === 'squads') renderSquadsView();
        break;
      }
      case 'user_updated': {
        if (ev.user) applyUserUpdate(ev.user);
        break;
      }
      case 'friend_updated': {
        if (ev.entry) {
          upsertFriend(ev.entry);
          if (ev.entry.status === 'pending_incoming') toast(`Friend request from @${ev.entry.user.username}`, 'info');
          renderAllSocial();
        }
        break;
      }
      case 'friend_removed': {
        SO.friends = SO.friends.filter(f => f.user.id !== ev.user_id);
        renderAllSocial();
        break;
      }
      case 'squad_invited': {
        if (ev.squad && !SO.squads.some(s => s.id === ev.squad.id)) {
          SO.squads.push(ev.squad);
          toast(`${ev.invited_by} added you to “${ev.squad.name}”`, 'success');
          renderAllSocial();
        }
        break;
      }
    }
  }

  window.__socialPostClip = openPostClipModal;
  window.__socialRenderSettings = renderSocialSettings;

  /* ============================================================
     Browser-Preview Mock API (for visual verification outside WebView2)
     ============================================================ */
  if (!isNative) {
    const now = Date.now();
    const mockPortrait = (bg1, bg2, face, accent) => `data:image/svg+xml;utf8,${encodeURIComponent(`<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 120 120"><defs><linearGradient id="g" x1="0" y1="0" x2="1" y2="1"><stop offset="0" stop-color="${bg1}"/><stop offset="1" stop-color="${bg2}"/></linearGradient></defs><rect width="120" height="120" fill="url(#g)"/><circle cx="60" cy="46" r="22" fill="${face}"/><path d="M22 118c4-26 20-38 38-38s34 12 38 38z" fill="${accent}"/></svg>`)}`;
    const avFilip = mockPortrait('#e5484d', '#7f1d1d', '#fde68a', '#1f2937');
    const avFendo = mockPortrait('#3b82f6', '#1e3a8a', '#e0f2fe', '#0f172a');
    const avBajci = mockPortrait('#10b981', '#065f46', '#d1fae5', '#111827');
    const mockUser = { id: 'u-filip', username: 'filip', display_name: 'Filip', avatar_color: '#e5484d', avatar_url: avFilip, created_at: now - 864e5 * 20, online: true, status: 'online' };
    const mockFendo = { id: 'u-fendo', username: 'fendo', display_name: 'Fendo', avatar_color: '#60a5fa', avatar_url: avFendo, created_at: now - 864e5 * 12, online: true, status: 'online' };
    const mockBajci = { id: 'u-bajci', username: 'bajciboss', display_name: 'Bajci', avatar_color: '#46d68f', avatar_url: avBajci, created_at: now - 864e5 * 10, online: true, status: 'idle' };
    const mockMuff = { id: 'u-muff', username: '2muff', display_name: '2muff', avatar_color: '#f0a43c', avatar_url: null, created_at: now - 864e5 * 4, online: false, status: 'offline' };
    let mockSquads = [
      { id: 'sq-1', name: 'Late Night Stack', invite_code: 'SZNSWCXN', icon_color: '#e5484d', owner_id: mockUser.id, created_at: now - 864e5 * 5, member_count: 4, clip_count: 2 },
      { id: 'sq-2', name: 'CS2 Premier', invite_code: 'CS2PRMR9', icon_color: '#6366f1', owner_id: mockFendo.id, created_at: now - 864e5 * 2, member_count: 3, clip_count: 1 },
    ];
    let mockSquadMembers = [
      { user: mockUser, role: 'owner', joined_at: now },
      { user: mockFendo, role: 'member', joined_at: now },
      { user: mockBajci, role: 'member', joined_at: now },
      { user: mockMuff, role: 'member', joined_at: now },
    ];
    let mockBlocked = [];
    let signedIn = !location.hash.includes('loggedout');
    let voiceState = {
      connected: location.hash.includes('incall') || location.hash.includes('groupcall'),
      channelId: location.hash.includes('groupcall') ? 'grp-1' : location.hash.includes('incall') ? 'vc-1' : null,
      channelLabel: location.hash.includes('groupcall') ? 'Friday Stack' : location.hash.includes('incall') ? 'Ranked Comms' : null,
      muted: false, deafened: false, speaking: true, pingMs: 21,
      peers: [
        { userId: mockFendo.id, username: 'fendo', displayName: 'Fendo', avatarColor: '#60a5fa', avatarUrl: avFendo, speakerId: 2, muted: false, deafened: false, speaking: true, localVolume: 1.15, localMuted: false },
        { userId: mockBajci.id, username: 'bajciboss', displayName: 'Bajci', avatarColor: '#46d68f', avatarUrl: avBajci, speakerId: 3, muted: true, deafened: false, speaking: false, localVolume: 1, localMuted: false },
      ],
      rooms: [
        { channel_id: 'vc-1', squad_id: 'sq-1', participants: [
          { user_id: mockFendo.id, username: 'fendo', display_name: 'Fendo', avatar_color: '#60a5fa', avatar_url: avFendo, speaker_id: 2, muted: false, deafened: false, speaking: true },
        ] },
        { channel_id: 'grp-1', squad_id: null, participants: [
          { user_id: mockFendo.id, username: 'fendo', display_name: 'Fendo', avatar_color: '#60a5fa', avatar_url: avFendo, speaker_id: 2, muted: false, deafened: false, speaking: true },
          { user_id: mockBajci.id, username: 'bajciboss', display_name: 'Bajci', avatar_color: '#46d68f', avatar_url: avBajci, speaker_id: 3, muted: true, deafened: false, speaking: false },
        ] },
      ],
    };
    const mockAlbums = [
      { id: 'alb-1', squad_id: 'sq-1', name: 'Best Clutches 2026', description: 'Unbelievable plays', created_by: mockUser.id, created_at: now - 864e5 * 3, clip_count: 2 },
      { id: 'alb-2', squad_id: 'sq-1', name: 'Funny Fails', description: '', created_by: mockFendo.id, created_at: now - 864e5, clip_count: 0 },
    ];
    const mockChannels = [
      { id: 'ch-1', squad_id: 'sq-1', name: 'general', kind: 'text', position: 0, created_at: now - 864e5 * 5 },
      { id: 'ch-2', squad_id: 'sq-1', name: 'clips', kind: 'text', position: 1, created_at: now - 864e5 * 5 },
      { id: 'vc-1', squad_id: 'sq-1', name: 'Ranked Comms', kind: 'voice', position: 2, created_at: now - 864e5 * 5 },
      { id: 'vc-2', squad_id: 'sq-1', name: 'Chill', kind: 'voice', position: 3, created_at: now - 864e5 * 5 },
    ];
    let mockDms = [
      { channel_id: 'grp-1', peer: mockFendo, is_group: true, name: 'Friday Stack', members: [mockUser, mockFendo, mockBajci], last_message: 'Hop in call, queue is live!', last_message_at: now - 120e3 },
      { channel_id: 'dm-1', peer: mockFendo, is_group: false, name: null, members: [mockUser, mockFendo], last_message: 'That Ascent clutch was crazy', last_message_at: now - 1200e3 },
      { channel_id: 'dm-2', peer: mockBajci, is_group: false, name: null, members: [mockUser, mockBajci], last_message: 'Ready in 5', last_message_at: now - 3600e3 },
    ];
    const mockMsgs = {
      'ch-1': [
        { id: 'm-1', channel_id: 'ch-1', author_id: mockFendo.id, author_name: 'Fendo', author_color: '#60a5fa', content: 'Hop in Ranked Comms, we need one more', created_at: now - 1800e3, reactions: [{ emoji: '🔥', count: 2, reacted_by_me: true }] },
        { id: 'm-2', channel_id: 'ch-1', author_id: mockUser.id, author_name: 'Filip', author_color: '#e5484d', content: 'Joining in 2 mins, just posted that Ascent 1v4 to the album', created_at: now - 900e3, reply_to_id: 'm-1', reply_to_author: 'Fendo', reply_to_preview: 'Hop in Ranked Comms, we need one more', reactions: [] },
      ],
      'dm-1': [
        { id: 'dm1-1', channel_id: 'dm-1', author_id: mockFendo.id, author_name: 'Fendo', author_color: '#60a5fa', author_avatar_url: avFendo, content: 'Check out **Mirage A-site smoke** — `bind v noclip` works in practice!', created_at: now - 864e5 - 3600e3, reactions: [{ emoji: '🔥', count: 1, reacted_by_me: true }], pinned: true },
        { id: 'dm1-2', channel_id: 'dm-1', author_id: mockUser.id, author_name: 'Filip', author_color: '#e5484d', author_avatar_url: avFilip, content: 'That Ascent clutch was crazy, watch https://liteclip.labeltranslator.com', created_at: now - 1200e3, reactions: [], pinned: false },
      ],
      'grp-1': [
        { id: 'gm-1', channel_id: 'grp-1', author_id: mockFendo.id, author_name: 'Fendo', author_color: '#60a5fa', author_avatar_url: avFendo, content: 'Started the Friday Stack call — jump in!', created_at: now - 600e3, reactions: [{ emoji: '🔥', count: 2, reacted_by_me: true }], pinned: true },
        { id: 'gm-2', channel_id: 'grp-1', author_id: mockBajci.id, author_name: 'Bajci', author_color: '#46d68f', author_avatar_url: avBajci, content: 'Grabbing water, muted for 30s', created_at: now - 420e3, reply_to_id: 'gm-1', reply_to_author: 'Fendo', reply_to_preview: 'Started the Friday Stack call — jump in!', edited_at: now - 400e3, reactions: [{ emoji: '😂', count: 1, reacted_by_me: false }], pinned: false },
        { id: 'gm-3', channel_id: 'grp-1', author_id: mockUser.id, author_name: 'Filip', author_color: '#e5484d', author_avatar_url: avFilip, content: 'On my way, just trimmed that Mirage clip', created_at: now - 120e3, reactions: [], pinned: false },
      ],
    };
    let mockFriends = [
      { user: mockFendo, status: 'accepted', since: now - 864e5 * 10 },
      { user: mockBajci, status: 'accepted', since: now - 864e5 * 8 },
      { user: mockMuff, status: 'pending_incoming', since: now - 3600e3 },
    ];

    window.__mockSocialApi = {
      serverHealth: () => ({ status: 'ok', version: '2.6.0' }),
      authLogin: ({ username }, _, ctx) => { signedIn = true; mockUser.username = username; mockUser.display_name = username; ctx.state.account = mockUser; ctx.state.wsConnected = true; return mockUser; },
      authRegister: ({ username, displayName }, _, ctx) => { signedIn = true; mockUser.username = username; mockUser.display_name = displayName || username; ctx.state.account = mockUser; ctx.state.wsConnected = true; return mockUser; },
      authLogout: (_, __, ctx) => { signedIn = false; ctx.state.account = null; ctx.state.wsConnected = false; return null; },
      updateProfile: ({ displayName, avatarColor }) => Object.assign(mockUser, { display_name: displayName || mockUser.display_name, avatar_color: avatarColor || mockUser.avatar_color }),
      uploadAvatar: ({ dataBase64 }) => Object.assign(mockUser, { avatar_url: dataBase64 }),
      removeAvatar: () => Object.assign(mockUser, { avatar_url: null }),
      listSquads: () => signedIn ? mockSquads : [],
      getSquad: ({ squadId }) => ({
        squad: mockSquads.find(s => s.id === squadId) || mockSquads[0],
        members: mockSquadMembers,
        channels: mockChannels,
        albums: mockAlbums,
        voice_states: voiceState.rooms.filter(r => r.squad_id === squadId),
      }),
      updateSquad: ({ squadId, name, iconColor }) => { const s = mockSquads.find(x => x.id === squadId); if (s) { if (name) s.name = name; if (iconColor) s.icon_color = iconColor; } return s; },
      kickSquadMember: ({ squadId, userId }) => {
        mockSquadMembers = mockSquadMembers.filter(m => m.user.id !== userId);
        const s = mockSquads.find(x => x.id === squadId) || mockSquads[0];
        if (s) s.member_count = mockSquadMembers.length;
        return { squad: s, members: mockSquadMembers, channels: mockChannels, albums: mockAlbums, voice_states: [] };
      },
      deleteSquad: ({ squadId }) => { mockSquads = mockSquads.filter(s => s.id !== squadId); return null; },
      regenerateInvite: ({ squadId }) => { const s = mockSquads.find(x => x.id === squadId); if (s) s.invite_code = 'NEWCODE8'; return s; },
      renameChannel: ({ channelId, name }) => { const c = mockChannels.find(x => x.id === channelId); if (c) c.name = name; return c; },
      listSquadClips: (_, __, ctx) => [
        { id: 'sc-1', squad_id: 'sq-1', uploader_id: mockUser.id, uploader_name: 'Filip', uploader_color: '#e5484d', title: '1v4 clutch on Ascent', description: '', game: 'Valorant', duration: 45.2, width: 1920, height: 1080, size_bytes: 34_000_000, has_thumb: true, stream_url: '', thumb_url: ctx.thumb(340, 3), album_ids: ['alb-1'], reactions: [{ emoji: 'fire', count: 3, reacted_by_me: true }, { emoji: 'skull', count: 1, reacted_by_me: false }], comment_count: 2, created_at: now - 3600e3 * 4 },
        { id: 'sc-2', squad_id: 'sq-1', uploader_id: mockFendo.id, uploader_name: 'Fendo', uploader_color: '#60a5fa', title: 'Ceiling shot double tap', description: '', game: 'Rocket League', duration: 22.4, width: 1920, height: 1080, size_bytes: 18_500_000, has_thumb: true, stream_url: '', thumb_url: ctx.thumb(190, 5), album_ids: ['alb-1'], reactions: [{ emoji: 'clap', count: 2, reacted_by_me: false }], comment_count: 0, created_at: now - 3600e3 * 18 },
      ],
      listMessages: ({ channelId, q, pinned }) => {
        let list = mockMsgs[channelId] || [];
        if (q) list = list.filter(m => (m.content || '').toLowerCase().includes(q.toLowerCase()));
        if (pinned) list = list.filter(m => m.pinned);
        return list;
      },
      sendMessage: ({ channelId, content, replyToId }) => {
        const ref = replyToId ? (mockMsgs[channelId] || []).find(x => x.id === replyToId) : null;
        const m = { id: 'm-' + Date.now(), channel_id: channelId, author_id: mockUser.id, author_name: mockUser.display_name, author_color: mockUser.avatar_color, author_avatar_url: mockUser.avatar_url, content, created_at: Date.now(), reply_to_id: ref?.id || null, reply_to_author: ref?.author_name || null, reply_to_preview: ref?.content || null, reactions: [], pinned: false };
        (mockMsgs[channelId] ||= []).push(m);
        return m;
      },
      editMessage: ({ messageId, content }) => {
        for (const list of Object.values(mockMsgs)) {
          const m = list.find(x => x.id === messageId);
          if (m) { m.content = content; m.edited_at = Date.now(); return m; }
        }
        throw new Error('Not found');
      },
      deleteMessage: ({ messageId }) => {
        for (const k of Object.keys(mockMsgs)) mockMsgs[k] = mockMsgs[k].filter(x => x.id !== messageId);
        return null;
      },
      togglePinMessage: ({ messageId }) => {
        for (const list of Object.values(mockMsgs)) {
          const m = list.find(x => x.id === messageId);
          if (m) { m.pinned = !m.pinned; return m; }
        }
        throw new Error('Not found');
      },
      toggleMessageReaction: ({ messageId, emoji }) => {
        for (const list of Object.values(mockMsgs)) {
          const m = list.find(x => x.id === messageId);
          if (m) {
            m.reactions ||= [];
            const ex = m.reactions.find(r => r.emoji === emoji);
            if (ex) {
              if (ex.reacted_by_me) { ex.count--; ex.reacted_by_me = false; if (ex.count <= 0) m.reactions = m.reactions.filter(r => r !== ex); }
              else { ex.count++; ex.reacted_by_me = true; }
            } else m.reactions.push({ emoji, count: 1, reacted_by_me: true });
            return m.reactions;
          }
        }
        return [];
      },
      sendTyping: () => null,
      declineCall: () => null,
      setPresenceStatus: () => null,
      setMutedChannels: () => null,
      setVoiceQuick: (args, _, ctx) => {
        if (args.echoCancellation !== undefined) ctx.state.settings.voiceEchoCancellation = args.echoCancellation;
        if (args.autoGain !== undefined) ctx.state.settings.voiceAutoGain = args.autoGain;
        if (args.noiseSuppression !== undefined) ctx.state.settings.voiceNoiseSuppression = args.noiseSuppression;
        if (args.inputDevice !== undefined) ctx.state.settings.voiceInputDevice = args.inputDevice;
        if (args.outputDevice !== undefined) ctx.state.settings.voiceOutputDevice = args.outputDevice;
        return ctx.state;
      },
      saveClip: () => ({ saved: true }),
      playSfx: () => null,
      listDms: () => mockDms,
      createDm: ({ username }) => mockDms.find(d => !d.is_group && d.peer.username === username) || { channel_id: 'dm-' + username, peer: mockFendo, is_group: false, members: [mockUser, mockFendo] },
      closeDm: ({ channelId }) => { mockDms = mockDms.filter(d => d.channel_id !== channelId); return null; },
      createGroupDm: ({ name, usernames }) => {
        const g = { channel_id: 'grp-' + Date.now(), peer: mockFendo, is_group: true, name: name || usernames.join(', '), members: [mockUser, mockFendo, mockBajci], last_message: null, last_message_at: Date.now() };
        mockDms.unshift(g);
        return g;
      },
      updateGroupDm: ({ channelId, name }) => { const g = mockDms.find(d => d.channel_id === channelId); if (g) g.name = name; return g; },
      addGroupMember: ({ channelId }) => mockDms.find(d => d.channel_id === channelId),
      leaveGroupDm: ({ channelId }) => { mockDms = mockDms.filter(d => d.channel_id !== channelId); return null; },
      listFriends: () => mockFriends,
      listBlocked: () => mockBlocked,
      blockUser: ({ userId }) => {
        const u = [mockFendo, mockBajci, mockMuff].find(x => x.id === userId) || { id: userId, username: userId, display_name: userId, avatar_color: '#6366f1', created_at: now, online: false };
        if (!mockBlocked.some(x => x.id === u.id)) mockBlocked.unshift(u);
        mockFriends = mockFriends.filter(f => f.user.id !== userId);
        return u;
      },
      unblockUser: ({ userId }) => { mockBlocked = mockBlocked.filter(u => u.id !== userId); return null; },
      searchUsers: ({ query }) => [{ id: 'u-q', username: query, display_name: query, avatar_color: '#a78bfa', created_at: now, online: true }],
      sendFriendRequest: ({ username }) => ({ user: { id: 'u-' + username, username, display_name: username, avatar_color: '#a78bfa', created_at: now, online: false }, status: 'pending_outgoing', since: Date.now() }),
      acceptFriend: ({ userId }) => { const f = mockFriends.find(x => x.user.id === userId); if (f) f.status = 'accepted'; return f; },
      removeFriend: ({ userId }) => { mockFriends = mockFriends.filter(x => x.user.id !== userId); return null; },
      listAudioDevices: () => ({ inputs: ['HyperX QuadCast', 'NVIDIA Broadcast'], outputs: ['SteelSeries Arctis Nova', 'Realtek Speakers'] }),
      joinVoice: ({ channelId, label }) => { voiceState = { ...voiceState, connected: true, channelId, channelLabel: label, pingMs: 21 }; return voiceState; },
      leaveVoice: () => { voiceState = { ...voiceState, connected: false, channelId: null, channelLabel: null }; return voiceState; },
      setVoiceMute: ({ muted }) => { voiceState.muted = muted; return voiceState; },
      setVoiceDeafen: ({ deafened }) => { voiceState.deafened = deafened; return voiceState; },
      setPeerVolume: () => voiceState,
      setPeerMuted: () => voiceState,
      toggleReaction: () => [{ emoji: 'fire', count: 4, reacted_by_me: true }],
      listClipComments: () => [{ id: 'cm-1', clip_id: 'sc-1', user_id: mockFendo.id, username: 'fendo', display_name: 'Fendo', avatar_color: '#60a5fa', content: 'Cleanest flick of the week', created_at: now - 1800e3 }],
      postClipComment: ({ content }) => ({ id: 'cm-' + Date.now(), user_id: mockUser.id, username: mockUser.username, display_name: mockUser.display_name, avatar_color: mockUser.avatar_color, content, created_at: Date.now() }),
      checkUpdate: () => null,
      installUpdate: () => null,
    };

    setTimeout(async () => {
      if (signedIn && !SO.user) {
        SO.user = mockUser;
        if (S.state) { S.state.account = mockUser; S.state.wsConnected = true; }
        SO.voice = voiceState;
        await loadSocialData();
        if (location.hash.includes('home')) {
          SO.space = 'home';
          SO.homeSection = 'friends';
          show('squads');
        } else if (location.hash.includes('dmcall')) {
          SO.space = 'home';
          SO.homeSection = 'dm';
          SO.activeDm = mockDms[1];
          SO.activeChannelId = mockDms[1].channel_id;
          SO.voice = { ...voiceState, connected: true, channelId: 'dm-1', channelLabel: 'DM · Fendo', pingMs: 19 };
          SO.callStartedAt.set('dm-1', { by: 'Filip', ts: Date.now() - 12000 });
          show('squads');
          await loadChannelMessages('dm-1');
          renderSquadsView();
        } else if (location.hash.includes('groupcall')) {
          SO.space = 'home';
          SO.homeSection = 'dm';
          SO.activeDm = mockDms[0];
          SO.activeChannelId = mockDms[0].channel_id;
          SO.callStartedAt.set('grp-1', { by: 'Fendo', ts: Date.now() - 420000 });
          show('squads');
          await loadChannelMessages('grp-1');
          SO.typing.set('grp-1', new Map([[mockFendo.id, { name: 'Fendo', until: Date.now() + 60000 }]]));
          renderSquadsView();
        }
        if (location.hash.includes('incomingcall') || location.hash.includes('ringing')) {
          startRinging({ channel_id: 'dm-1', channel_name: 'Fendo', is_group: false, caller: mockFendo });
        }
        if (location.hash.includes('profile')) {
          openProfileModal(false);
        }
      }
      renderSidebarSocial();
    }, 150);
  }
})();
