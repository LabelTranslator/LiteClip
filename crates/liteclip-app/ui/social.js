'use strict';
/* LiteClip Social: Auth, Unified Squads (Albums + Clips + Text Channels + Voice + DMs),
   Friends, Post-to-Squad, Voice Controls & Auto-Updater — built 1:1 on app.css design tokens. */
(() => {
  const LC = window.LC;
  if (!LC) return;
  const {
    $, $$, E, S, SET, isNative,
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

  const SO = {
    user: null,
    serverHealth: null,
    authMode: 'login',
    showCustomServer: false,
    squads: [],
    activeSquadId: null,
    squadDetail: null,
    // section: 'clips' | 'channel' | 'dm'
    section: 'clips',
    activeAlbumId: null, // null = All Clips
    activeChannelId: null,
    activeDm: null, // DmConversation
    squadClips: [],
    squadQuery: '',
    messages: new Map(), // channelId -> ChatMessage[]
    dms: [],
    friends: [],
    searchUsers: [],
    showMembers: false,
    voice: { connected: false, channelId: null, channelLabel: null, muted: false, deafened: false, speaking: false, pingMs: 0, peers: [], rooms: [] },
    audioDevices: { inputs: [], outputs: [] },
    loadedDevices: false,
    initialDataLoaded: false,
  };

  const initial = name => String(name || '?').trim().charAt(0).toUpperCase() || '?';
  const avatarColor = c => (/^#[0-9a-f]{6}$/i.test(c || '') ? c : '#e5484d');
  const serverBase = () => (S.state?.settings?.serverUrl || 'https://liteclip.labeltranslator.com').replace(/\/+$/, '');

  /* ============================================================
     Sidebar Dock: Account Chip, Voice Connected Bar, Update Pill
     ============================================================ */
  function renderSidebarSocial() {
    const st = S.state;
    const u = SO.user;

    // Account chip
    if (u) {
      E.acctAv.textContent = initial(u.display_name || u.username);
      E.acctAv.style.background = avatarColor(u.avatar_color);
      E.acctName.textContent = u.display_name || u.username;
      E.acctSub.textContent = `@${u.username} · ${st?.wsConnected ? 'Online' : 'Connecting…'}`;
      E.acctDot.hidden = !st?.wsConnected;
    } else {
      E.acctAv.textContent = '?';
      E.acctAv.style.background = 'var(--surface-3)';
      E.acctName.textContent = 'Sign in';
      E.acctSub.textContent = 'Squads, chat & voice';
      E.acctDot.hidden = true;
    }

    // Nav badges
    E.countSquads.textContent = u && SO.squads.length ? String(SO.squads.length) : '';
    const incoming = SO.friends.filter(f => f.status === 'pending_incoming').length;
    E.countFriends.textContent = incoming ? String(incoming) : (u && SO.friends.filter(f => f.status === 'accepted').length ? String(SO.friends.filter(f => f.status === 'accepted').length) : '');
    E.countFriends.classList.toggle('alert', incoming > 0);

    // Update available pill
    const upd = st?.update;
    E.updatePill.hidden = !upd;
    if (upd) {
      E.updatePill.disabled = !!upd.installing;
      E.updatePillText.textContent = upd.installing
        ? (upd.progressText || 'Updating…')
        : `Update to v${upd.version}`;
    }

    // Voice connected dock
    const v = SO.voice;
    E.voiceDock.hidden = !v?.connected;
    if (v?.connected) {
      E.voiceDockName.textContent = v.channelLabel || 'Voice Call';
      E.voiceDockMeta.textContent = v.pingMs > 0 ? `Connected · ${v.pingMs} ms` : 'Voice Connected';
      E.vdMute.classList.toggle('active', !!v.muted);
      E.vdMute.innerHTML = icon(v.muted ? 'mute' : 'mic');
      E.vdDeafen.classList.toggle('active', !!v.deafened);
      E.vdDeafen.innerHTML = icon('headphones');
    }
  }

  E.accountChip.addEventListener('click', () => {
    if (!SO.user) return navigateTo('squads');
    openMenu([
      { label: `${SO.user.display_name} (@${SO.user.username})`, icon: 'user', disabled: true, run: () => {} },
      '-',
      { label: 'Open Squads', icon: 'users', run: () => navigateTo('squads') },
      { label: 'Friends', icon: 'userPlus', run: () => navigateTo('friends') },
      { label: 'Voice & Account Settings', icon: 'sliders', run: () => navigateTo('settings') },
      '-',
      { label: 'Sign out', icon: 'logout', danger: true, run: signOut },
    ], { anchor: E.accountChip });
  });

  E.updatePill.addEventListener('click', () => {
    call('installUpdate').catch(e => toast(e.message, 'error'));
  });

  E.vdMute.addEventListener('click', () => {
    call('setVoiceMute', { muted: !SO.voice.muted }).then(applyVoiceState).catch(e => toast(e.message, 'error'));
  });
  E.vdDeafen.addEventListener('click', () => {
    call('setVoiceDeafen', { deafened: !SO.voice.deafened }).then(applyVoiceState).catch(e => toast(e.message, 'error'));
  });
  E.vdLeave.addEventListener('click', () => {
    call('leaveVoice').then(applyVoiceState).catch(e => toast(e.message, 'error'));
  });

  async function signOut() {
    try {
      await call('authLogout');
      SO.user = null;
      SO.squads = [];
      SO.activeSquadId = null;
      SO.squadDetail = null;
      SO.squadClips = [];
      SO.dms = [];
      SO.friends = [];
      SO.messages.clear();
      SO.initialDataLoaded = false;
      renderAllSocial();
      toast('Signed out', 'info');
    } catch (e) { toast(e.message, 'error'); }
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
        <p>Add friends by username, share clips into Squad albums, chat, and talk in voice.</p>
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
          : 'New to LiteClip Squads? <button type="button" data-act="switch">Create an account</button>'}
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
      if (username.length < 2) {
        errEl.textContent = 'Username must be at least 2 characters.';
        errEl.hidden = false;
        return;
      }
      if (password.length < 4) {
        errEl.textContent = 'Password must be at least 4 characters.';
        errEl.hidden = false;
        return;
      }
      submitBtn.disabled = true;
      submitBtn.textContent = isReg ? 'Creating account…' : 'Signing in…';
      try {
        const user = await call(isReg ? 'authRegister' : 'authLogin', { username, displayName, password, serverUrl });
        SO.user = user;
        await loadSocialData();
        renderAllSocial();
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
      const h = await call('serverHealth');
      SO.serverHealth = { ok: true, version: h?.version || '2.0' };
    } catch {
      SO.serverHealth = { ok: false, version: '' };
    }
    if (!SO.user) {
      if (S.view === 'squads') renderSquadsView();
      if (S.view === 'friends') renderFriendsView();
    }
  }

  /* ============================================================
     Data Loading
     ============================================================ */
  async function loadSocialData() {
    if (!SO.user) return;
    SO.initialDataLoaded = true;
    const [sqRes, dmRes, frRes] = await Promise.allSettled([
      call('listSquads'),
      call('listDms'),
      call('listFriends'),
    ]);
    if (sqRes.status === 'fulfilled') SO.squads = sqRes.value || [];
    if (dmRes.status === 'fulfilled') SO.dms = dmRes.value || [];
    if (frRes.status === 'fulfilled') SO.friends = frRes.value || [];

    if (!SO.activeSquadId || !SO.squads.some(s => s.id === SO.activeSquadId)) {
      SO.activeSquadId = SO.squads[0]?.id || null;
    }
    if (SO.activeSquadId) {
      await loadSquadDetail(SO.activeSquadId);
    } else {
      SO.squadDetail = null;
      SO.squadClips = [];
    }
    renderAllSocial();
  }

  async function loadSquadDetail(squadId) {
    if (!squadId) return;
    SO.activeSquadId = squadId;
    try {
      const detail = await call('getSquad', { squadId });
      if (SO.activeSquadId !== squadId) return;
      SO.squadDetail = detail;
      // Refresh voice rooms from server detail
      if (Array.isArray(detail.voice_states)) {
        const other = (SO.voice.rooms || []).filter(r => r.squad_id !== squadId);
        SO.voice.rooms = [...other, ...detail.voice_states];
      }
      await loadSquadClips();
    } catch (e) { toast(e.message, 'error'); }
    renderSquadsView();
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
    if (S.view === 'squads' && SO.section === 'clips') renderSquadStage();
  }

  async function loadChannelMessages(channelId) {
    if (!channelId) return;
    try {
      const msgs = await call('listMessages', { channelId, limit: 80 });
      SO.messages.set(channelId, msgs || []);
    } catch (e) { toast(e.message, 'error'); }
    if (S.view === 'squads' && (SO.section === 'channel' || SO.section === 'dm') && SO.activeChannelId === channelId) {
      renderSquadStage(true);
    }
  }

  /* ============================================================
     Unified Squads View (Clips & Albums + Text + Voice + DMs)
     ============================================================ */
  function renderSquadsView() {
    const signedIn = !!SO.user;
    E.squadsAuth.hidden = signedIn;
    E.squadsWorkspace.hidden = !signedIn;
    if (!signedIn) {
      renderAuthInto(E.squadsAuth);
      return;
    }
    renderSquadRail();
    renderSquadStage();
  }

  function voiceParticipantsFor(channelId) {
    const room = (SO.voice.rooms || []).find(r => r.channel_id === channelId);
    const list = room?.participants ? room.participants.map(p => ({ ...p })) : [];
    // Overlay real-time local speaking/mute states when connected to this channel
    if (SO.voice.connected && SO.voice.channelId === channelId) {
      if (SO.user && !list.some(p => p.user_id === SO.user.id)) {
        list.unshift({
          user_id: SO.user.id,
          username: SO.user.username,
          display_name: SO.user.display_name,
          avatar_color: SO.user.avatar_color,
          speaker_id: 0,
          muted: !!SO.voice.muted,
          deafened: !!SO.voice.deafened,
          speaking: !!SO.voice.speaking,
        });
      }
      const peerMap = new Map((SO.voice.peers || []).map(p => [p.userId, p]));
      for (const p of list) {
        if (SO.user && p.user_id === SO.user.id) {
          p.speaking = !!SO.voice.speaking;
          p.muted = !!SO.voice.muted;
          p.deafened = !!SO.voice.deafened;
        } else if (peerMap.has(p.user_id)) {
          const lp = peerMap.get(p.user_id);
          p.speaking = !!lp.speaking;
          p.muted = !!lp.muted;
          p.deafened = !!lp.deafened;
        }
      }
    }
    return list;
  }

  function renderSquadRail() {
    const d = SO.squadDetail;
    const sq = d?.squad || SO.squads.find(s => s.id === SO.activeSquadId);

    if (sq) {
      E.sqSwitchLabel.innerHTML = `<span class="sq-badge" style="background:${avatarColor(sq.icon_color)}">${esc(initial(sq.name))}</span><span class="sq-item-name">${esc(sq.name)}</span>`;
    } else {
      E.sqSwitchLabel.innerHTML = '<span class="sq-item-name">No Squads yet</span>';
    }

    const rail = E.sqRailScroll;
    if (!sq || !d) {
      rail.innerHTML = `<div class="sq-sec">
        <div class="sq-empty-note" style="padding:10px 8px;line-height:1.5">Create a Squad or join a friend's invite code to share clips, albums, chat, and voice.</div>
        <div style="display:flex;flex-direction:column;gap:6px;padding:6px 4px">
          <button class="btn btn-primary" data-sq-act="createSquad">${icon('plus')}New Squad</button>
          <button class="btn" data-sq-act="joinSquad">${icon('link')}Join by code</button>
        </div>
      </div>${renderDmRailSection()}`;
      bindRailEvents(rail);
      return;
    }

    const albums = d.albums || [];
    const textChs = (d.channels || []).filter(c => c.kind === 'text');
    const voiceChs = (d.channels || []).filter(c => c.kind === 'voice');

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

    const textHtml = textChs.length ? textChs.map(c => `
      <button class="sq-item${SO.section === 'channel' && SO.activeChannelId === c.id ? ' active' : ''}" data-pick-ch="${esc(c.id)}">
        ${icon('hash')}<span class="sq-item-name">${esc(c.name)}</span>
      </button>
    `).join('') : '<div class="sq-empty-note">No text channels</div>';

    const voiceHtml = voiceChs.length ? voiceChs.map(c => {
      const joined = SO.voice.connected && SO.voice.channelId === c.id;
      const parts = voiceParticipantsFor(c.id);
      return `
        <button class="sq-item${joined ? ' voice-on' : ''}" data-join-vc="${esc(c.id)}" data-vc-name="${esc(c.name)}">
          ${icon('vol')}<span class="sq-item-name">${esc(c.name)}</span><span class="sq-item-cnt">${parts.length || ''}</span>
        </button>
        ${parts.length ? `<div class="vc-members">${parts.map(p => `
          <div class="vc-member${p.speaking ? ' speaking' : ''}">
            <span class="vc-av" style="background:${avatarColor(p.avatar_color)}">${esc(initial(p.display_name || p.username))}</span>
            <span class="vc-member-name">${esc(p.display_name || p.username)}</span>
            ${p.deafened ? icon('headphones') : p.muted ? icon('mute') : ''}
          </div>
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
      ${renderDmRailSection()}
    `;
    bindRailEvents(rail);
  }

  function renderDmRailSection() {
    const items = SO.dms.length ? SO.dms.map(dm => {
      const active = SO.section === 'dm' && SO.activeChannelId === dm.channel_id;
      return `<button class="sq-item${active ? ' active' : ''}" data-pick-dm="${esc(dm.channel_id)}">
        <span class="dm-dot${dm.peer.online ? ' on' : ''}"></span>
        <span class="sq-item-name">${esc(dm.peer.display_name || dm.peer.username)}</span>
      </button>`;
    }).join('') : '<div class="sq-empty-note">No DMs yet</div>';
    return `<div class="sq-sec">
      <div class="sq-sec-head"><span>Direct Messages</span><button class="sq-sec-add" data-sq-act="newDm" title="New direct message">${icon('plus')}</button></div>
      ${items}
    </div>`;
  }

  function bindRailEvents(rail) {
    rail.onclick = e => {
      const actBtn = e.target.closest('[data-sq-act]');
      if (actBtn) {
        const a = actBtn.dataset.sqAct;
        if (a === 'createSquad') openCreateSquadModal();
        else if (a === 'joinSquad') openJoinSquadModal();
        else if (a === 'createAlbum') openCreateAlbumModal();
        else if (a === 'createTextCh') openCreateChannelModal('text');
        else if (a === 'createVoiceCh') openCreateChannelModal('voice');
        else if (a === 'newDm') openNewDmModal();
        return;
      }
      const albBtn = e.target.closest('[data-pick-album]');
      if (albBtn) {
        SO.section = 'clips';
        SO.activeAlbumId = albBtn.dataset.pickAlbum || null;
        SO.activeChannelId = null;
        SO.activeDm = null;
        renderSquadRail();
        loadSquadClips();
        return;
      }
      const chBtn = e.target.closest('[data-pick-ch]');
      if (chBtn) {
        SO.section = 'channel';
        SO.activeChannelId = chBtn.dataset.pickCh;
        SO.activeDm = null;
        renderSquadRail();
        renderSquadStage(true);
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
        return;
      }
      const dmBtn = e.target.closest('[data-pick-dm]');
      if (dmBtn) {
        const dm = SO.dms.find(x => x.channel_id === dmBtn.dataset.pickDm);
        if (!dm) return;
        SO.section = 'dm';
        SO.activeChannelId = dm.channel_id;
        SO.activeDm = dm;
        renderSquadRail();
        renderSquadStage(true);
        loadChannelMessages(dm.channel_id);
      }
    };

    rail.oncontextmenu = e => {
      const albBtn = e.target.closest('[data-pick-album]');
      if (albBtn && albBtn.dataset.pickAlbum) {
        e.preventDefault();
        const albId = albBtn.dataset.pickAlbum;
        const albName = albBtn.dataset.albumName || 'this album';
        openMenu([
          {
            label: 'Delete album', icon: 'trash', danger: true, run: async () => {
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

  E.sqSwitchBtn.addEventListener('click', () => {
    const items = SO.squads.map(s => ({
      label: s.name,
      sub: `${plural(s.member_count, 'member')} · ${plural(s.clip_count, 'clip')}`,
      checked: s.id === SO.activeSquadId,
      run: () => {
        SO.section = 'clips';
        SO.activeAlbumId = null;
        SO.activeChannelId = null;
        loadSquadDetail(s.id);
      },
    }));
    if (items.length) items.push('-');
    items.push(
      { label: 'New Squad…', icon: 'plus', run: openCreateSquadModal },
      { label: 'Join by invite code…', icon: 'link', run: openJoinSquadModal },
    );
    if (SO.squadDetail?.squad) {
      const sq = SO.squadDetail.squad;
      items.push(
        '-',
        { label: 'Invite friend by @username…', icon: 'userPlus', run: openInviteMemberModal },
        { label: `Copy invite code (${sq.invite_code})`, icon: 'copy', run: () => call('copyText', { text: sq.invite_code }).then(() => toast('Squad invite code copied', 'success')) },
        {
          label: 'Leave Squad', icon: 'logout', danger: true, run: async () => {
            if (!await confirmDialog({ title: `Leave “${sq.name}”?`, text: 'You can rejoin later with an invite code.', confirm: 'Leave', danger: true })) return;
            try {
              await call('leaveSquad', { squadId: sq.id });
              SO.activeSquadId = null;
              await loadSocialData();
              toast(`Left ${sq.name}`, 'info');
            } catch (err) { toast(err.message, 'error'); }
          },
        },
      );
    }
    openMenu(items, { anchor: E.sqSwitchBtn });
  });

  E.sqMoreBtn.addEventListener('click', () => {
    const items = [
      { label: 'New Squad…', icon: 'plus', run: openCreateSquadModal },
      { label: 'Join Squad by code…', icon: 'link', run: openJoinSquadModal },
    ];
    if (SO.activeSquadId) {
      items.push(
        '-',
        { label: 'Invite by @username…', icon: 'userPlus', run: openInviteMemberModal },
        { label: 'Create Album…', icon: 'folder', run: openCreateAlbumModal },
        { label: 'Create Text Channel…', icon: 'hash', run: () => openCreateChannelModal('text') },
        { label: 'Create Voice Channel…', icon: 'vol', run: () => openCreateChannelModal('voice') },
      );
    }
    openMenu(items, { anchor: E.sqMoreBtn, align: 'right' });
  });

  function renderSquadStage(scrollBottom = false) {
    const stage = E.sqStage;
    if (SO.section === 'channel' || SO.section === 'dm') {
      renderChatStage(stage, scrollBottom);
      return;
    }
    renderClipsStage(stage);
  }

  function renderClipsStage(stage) {
    const d = SO.squadDetail;
    const sq = d?.squad;
    if (!sq) {
      stage.innerHTML = `<div class="empty">
        <div class="empty-mark">${icon('users')}</div>
        <h2>Your Squad hub</h2>
        <p>Create a Squad or join a friend's invite code to organize clips into albums, chat, and hop into low-RAM voice calls.</p>
        <div class="empty-actions">
          <button class="btn btn-primary" data-a="create">${icon('plus')}New Squad</button>
          <button class="btn" data-a="join">${icon('link')}Join by code</button>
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
    $('#sqClipSearchClear', stage)?.addEventListener('click', () => {
      SO.squadQuery = '';
      loadSquadClips();
    });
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
          const cid = rbtn.dataset.cid, emoji = rbtn.dataset.emoji;
          try {
            const updated = await call('toggleReaction', { clipId: cid, emoji });
            const c = SO.squadClips.find(x => x.id === cid);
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
      const on = !!found?.reacted_by_me;
      return `<button class="react-pill${on ? ' on' : ''}" data-cid="${esc(c.id)}" data-emoji="${key}">${em}${cnt ? ` ${cnt}` : ''}</button>`;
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
     Chat / DM Stage
     ============================================================ */
  function renderChatStage(stage, scrollBottom) {
    const isDm = SO.section === 'dm';
    const chId = SO.activeChannelId;
    const ch = !isDm ? (SO.squadDetail?.channels || []).find(c => c.id === chId) : null;
    const dm = isDm ? SO.activeDm : null;
    const title = isDm ? (dm?.peer?.display_name || dm?.peer?.username || 'Direct Message') : (ch?.name || 'Channel');
    const msgs = SO.messages.get(chId) || [];
    const inDmCall = isDm && SO.voice.connected && SO.voice.channelId === chId;

    const membersHtml = !isDm && SO.showMembers && SO.squadDetail?.members ? `
      <aside class="sq-members">
        <h4>Members — ${SO.squadDetail.members.length}</h4>
        ${SO.squadDetail.members.map(m => `
          <div class="sq-member-row">
            <span class="acct-av" style="background:${avatarColor(m.user.avatar_color)}">${esc(initial(m.user.display_name || m.user.username))}</span>
            <span class="sq-item-name">${esc(m.user.display_name || m.user.username)}</span>
            <span class="dm-dot${m.user.online ? ' on' : ''}"></span>
          </div>
        `).join('')}
      </aside>` : '';

    stage.innerHTML = `
      <header class="topbar">
        <h1 class="page-title">
          ${isDm ? `<span class="dm-dot${dm?.peer?.online ? ' on' : ''}"></span>` : icon('hash')}
          <span>${esc(title)}</span>
          ${isDm && dm?.peer ? `<span class="page-count">@${esc(dm.peer.username)}</span>` : ''}
        </h1>
        ${isDm ? `<button class="btn ${inDmCall ? 'btn-danger' : 'btn-primary'}" id="dmCallBtn">${icon(inDmCall ? 'phoneOff' : 'phone')}${inDmCall ? 'End call' : 'Voice call'}</button>`
          : `<button class="btn btn-ghost" id="chatMembersBtn">${icon('users')}Members (${SO.squadDetail?.members?.length || 0})</button>`}
      </header>
      <div class="sq-stage-body">
        <div class="chat-wrap">
          <div class="chat-feed" id="chatFeed">
            ${msgs.length ? msgs.map(buildMessageHtml).join('')
              : `<div class="empty">
                  <div class="empty-mark">${icon(isDm ? 'chat' : 'hash')}</div>
                  <h2>Start of ${isDm ? esc(title) : '#' + esc(title)}</h2>
                  <p>Send a message, drop an attachment, or share a Squad clip.</p>
                </div>`}
          </div>
          <form class="chat-composer" id="chatForm">
            <button class="icon-btn" type="button" id="chatAttachBtn" title="Attach file">${icon('paperclip')}</button>
            ${!isDm && SO.squadClips.length ? `<button class="icon-btn" type="button" id="chatShareClipBtn" title="Share a Squad clip">${icon('film')}</button>` : ''}
            <input class="field" id="chatInput" type="text" placeholder="Message ${isDm ? esc(title) : '#' + esc(title)}" autocomplete="off">
            <button class="btn btn-primary" type="submit">${icon('send')}Send</button>
          </form>
        </div>
        ${membersHtml}
      </div>
    `;

    const feed = $('#chatFeed', stage);
    if (scrollBottom && feed) feed.scrollTop = feed.scrollHeight;

    $('#dmCallBtn', stage)?.addEventListener('click', () => {
      if (inDmCall) {
        call('leaveVoice').then(applyVoiceState).catch(e => toast(e.message, 'error'));
      } else {
        call('joinVoice', { channelId: chId, label: `DM · ${title}` }).then(applyVoiceState).catch(e => toast(e.message, 'error'));
      }
    });
    $('#chatMembersBtn', stage)?.addEventListener('click', () => {
      SO.showMembers = !SO.showMembers;
      renderChatStage(stage, false);
    });
    $('#chatAttachBtn', stage)?.addEventListener('click', async () => {
      try {
        const msg = await call('attachFileToChannel', { channelId: chId });
        if (msg) { pushMessage(msg); renderChatStage(stage, true); }
      } catch (e) { toast(e.message, 'error'); }
    });
    $('#chatShareClipBtn', stage)?.addEventListener('click', () => {
      openMenu(SO.squadClips.slice(0, 12).map(c => ({
        label: c.title,
        icon: 'film',
        run: async () => {
          try {
            const msg = await call('sendMessage', { channelId: chId, content: '', clipId: c.id });
            pushMessage(msg);
            renderChatStage(stage, true);
          } catch (e) { toast(e.message, 'error'); }
        },
      })), { anchor: $('#chatShareClipBtn', stage) });
    });

    const form = $('#chatForm', stage);
    const input = $('#chatInput', stage);
    form?.addEventListener('submit', async e => {
      e.preventDefault();
      const text = input.value.trim();
      if (!text) return;
      input.value = '';
      try {
        const msg = await call('sendMessage', { channelId: chId, content: text });
        pushMessage(msg);
        renderChatStage(stage, true);
        $('#chatInput', stage)?.focus();
      } catch (err) {
        input.value = text;
        toast(err.message, 'error');
      }
    });

    feed?.addEventListener('click', e => {
      const emb = e.target.closest('.chat-embed[data-msg-id]');
      if (emb) {
        const m = msgs.find(x => x.id === emb.dataset.msgId);
        if (m?.clip) openSquadClipViewer(m.clip);
        return;
      }
      const img = e.target.closest('.chat-att-img[data-url]');
      if (img) call('openUrl', { url: img.dataset.url }).catch(() => {});
    });
  }

  function buildMessageHtml(m) {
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
      if ((m.attachment.content_type || '').startsWith('image/')) {
        attHtml = `<img class="chat-att-img" src="${esc(m.attachment.url)}" data-url="${esc(m.attachment.url)}" alt="${esc(m.attachment.filename)}" loading="lazy">`;
      } else {
        attHtml = `<a class="chat-att-file" href="${esc(m.attachment.url)}" target="_blank">${icon('paperclip')}<span>${esc(m.attachment.filename)}</span><span class="muted">${fmtSize(m.attachment.size_bytes)}</span></a>`;
      }
    }

    return `<div class="chat-msg">
      <span class="chat-av" style="background:${avatarColor(m.author_color)}">${esc(initial(m.author_name))}</span>
      <div class="chat-body">
        <div class="chat-head">
          <span class="chat-author" style="color:${avatarColor(m.author_color)}">${esc(m.author_name)}</span>
          <span class="chat-time">${esc(fmtDate(m.created_at))}</span>
        </div>
        ${m.content ? `<div class="chat-text">${esc(m.content)}</div>` : ''}
        ${clipHtml}
        ${attHtml}
      </div>
    </div>`;
  }

  function pushMessage(msg) {
    const list = SO.messages.get(msg.channel_id) || [];
    if (!list.some(x => x.id === msg.id)) {
      list.push(msg);
      SO.messages.set(msg.channel_id, list);
    }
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
        {
          label: 'Copy watch link', run: () => {
            call('copyText', { text: watchUrl }).then(() => toast('Watch link copied to clipboard', 'success'));
          },
        },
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
        if (S.view === 'squads' && SO.section === 'clips') renderSquadStage();
      } catch (err) { toast(err.message, 'error'); }
    });

    let comments = [];
    const renderComments = () => {
      const listEl = $('#viewerComments', m.el);
      if (!listEl) return;
      if (!comments.length) {
        listEl.innerHTML = '<div class="muted" style="font-size:12px">No comments yet.</div>';
        return;
      }
      listEl.innerHTML = comments.map(c => `
        <div class="chat-msg">
          <span class="chat-av" style="width:24px;height:24px;font-size:11px;background:${avatarColor(c.avatar_color)}">${esc(initial(c.display_name || c.username))}</span>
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

    try {
      comments = (await call('listClipComments', { clipId: clip.id })) || [];
      renderComments();
    } catch { comments = []; renderComments(); }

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
      } catch (err) {
        inp.value = content;
        toast(err.message, 'error');
      }
    });
  }

  /* ============================================================
     Friends View
     ============================================================ */
  function renderFriendsView() {
    const signedIn = !!SO.user;
    E.friendsAuth.hidden = signedIn;
    E.friendsBody.hidden = !signedIn;
    E.friendSearchWrap.hidden = !signedIn;
    E.friendAddQuickBtn.hidden = !signedIn;
    E.friendsRefreshBtn.hidden = !signedIn;

    if (!signedIn) {
      E.friendsCount.textContent = '';
      renderAuthInto(E.friendsAuth);
      return;
    }

    const accepted = SO.friends.filter(f => f.status === 'accepted');
    const incoming = SO.friends.filter(f => f.status === 'pending_incoming');
    const outgoing = SO.friends.filter(f => f.status === 'pending_outgoing');
    E.friendsCount.textContent = accepted.length ? String(accepted.length) : '';

    let html = '';

    if (SO.searchUsers.length) {
      html += `<section class="set-group"><h2>Search results</h2><div class="set-card">
        ${SO.searchUsers.map(u => `
          <div class="friend-row">
            <span class="acct-av" style="background:${avatarColor(u.avatar_color)}">${esc(initial(u.display_name || u.username))}</span>
            <div class="friend-info"><b>${esc(u.display_name || u.username)}</b><span>@${esc(u.username)}</span></div>
            <div class="friend-actions"><button class="btn btn-primary" data-fr-add="${esc(u.username)}">${icon('userPlus')}Add friend</button></div>
          </div>
        `).join('')}
      </div></section>`;
    }

    if (incoming.length) {
      html += `<section class="set-group"><h2>Incoming requests (${incoming.length})</h2><div class="set-card">
        ${incoming.map(f => `
          <div class="friend-row">
            <span class="acct-av" style="background:${avatarColor(f.user.avatar_color)}">${esc(initial(f.user.display_name || f.user.username))}</span>
            <div class="friend-info"><b>${esc(f.user.display_name || f.user.username)}</b><span>@${esc(f.user.username)}</span></div>
            <div class="friend-actions">
              <button class="btn btn-primary" data-fr-accept="${esc(f.user.id)}">Accept</button>
              <button class="btn btn-ghost" data-fr-remove="${esc(f.user.id)}">Decline</button>
            </div>
          </div>
        `).join('')}
      </div></section>`;
    }

    if (outgoing.length) {
      html += `<section class="set-group"><h2>Sent requests (${outgoing.length})</h2><div class="set-card">
        ${outgoing.map(f => `
          <div class="friend-row">
            <span class="acct-av" style="background:${avatarColor(f.user.avatar_color)}">${esc(initial(f.user.display_name || f.user.username))}</span>
            <div class="friend-info"><b>${esc(f.user.display_name || f.user.username)}</b><span>@${esc(f.user.username)} · Pending</span></div>
            <div class="friend-actions"><button class="btn btn-ghost" data-fr-remove="${esc(f.user.id)}">Cancel</button></div>
          </div>
        `).join('')}
      </div></section>`;
    }

    if (accepted.length) {
      html += `<section class="set-group"><h2>Friends (${accepted.length})</h2><div class="set-card">
        ${accepted.map(f => `
          <div class="friend-row">
            <span class="acct-av" style="background:${avatarColor(f.user.avatar_color)}">${esc(initial(f.user.display_name || f.user.username))}</span>
            <div class="friend-info">
              <b>${esc(f.user.display_name || f.user.username)}</b>
              <span><i class="dm-dot${f.user.online ? ' on' : ''}"></i>@${esc(f.user.username)} · ${f.user.online ? 'Online' : 'Offline'}</span>
            </div>
            <div class="friend-actions">
              <button class="btn" data-fr-dm="${esc(f.user.username)}">${icon('chat')}Message</button>
              <button class="btn" data-fr-call="${esc(f.user.username)}">${icon('phone')}Call</button>
              <button class="icon-btn sm" data-fr-remove="${esc(f.user.id)}" title="Remove friend">${icon('x')}</button>
            </div>
          </div>
        `).join('')}
      </div></section>`;
    } else if (!incoming.length && !outgoing.length && !SO.searchUsers.length) {
      html += `<div class="empty">
        <div class="empty-mark">${icon('userPlus')}</div>
        <h2>No friends yet</h2>
        <p>Type a friend's @username above to send a friend request, message them, or hop in a voice call.</p>
      </div>`;
    }

    E.friendsBody.innerHTML = html;
  }

  let friendSearchTimer = 0;
  E.friendSearch.addEventListener('input', () => {
    const q = E.friendSearch.value.trim().replace(/^@/, '');
    clearTimeout(friendSearchTimer);
    if (!q) { SO.searchUsers = []; renderFriendsView(); return; }
    friendSearchTimer = setTimeout(async () => {
      try {
        const res = await call('searchUsers', { query: q });
        SO.searchUsers = (res || []).filter(u => u.id !== SO.user?.id);
        renderFriendsView();
      } catch {}
    }, 220);
  });
  E.friendSearchClear.addEventListener('click', () => {
    E.friendSearch.value = '';
    SO.searchUsers = [];
    renderFriendsView();
  });
  E.friendAddQuickBtn.addEventListener('click', async () => {
    const u = E.friendSearch.value.trim().replace(/^@/, '');
    if (!u) { E.friendSearch.focus(); return; }
    try {
      const entry = await call('sendFriendRequest', { username: u });
      upsertFriend(entry);
      E.friendSearch.value = '';
      SO.searchUsers = [];
      renderAllSocial();
      toast(`Friend request sent to @${u}`, 'success');
    } catch (e) { toast(e.message, 'error'); }
  });
  E.friendsRefreshBtn.addEventListener('click', loadSocialData);

  E.friendsBody.addEventListener('click', async e => {
    const addBtn = e.target.closest('[data-fr-add]');
    if (addBtn) {
      try {
        const entry = await call('sendFriendRequest', { username: addBtn.dataset.frAdd });
        upsertFriend(entry);
        SO.searchUsers = [];
        E.friendSearch.value = '';
        renderAllSocial();
        toast(`Friend request sent to @${addBtn.dataset.frAdd}`, 'success');
      } catch (err) { toast(err.message, 'error'); }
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
    const dmBtn = e.target.closest('[data-fr-dm]');
    if (dmBtn) {
      await openDmByUsername(dmBtn.dataset.frDm, false);
      return;
    }
    const callBtn = e.target.closest('[data-fr-call]');
    if (callBtn) {
      await openDmByUsername(callBtn.dataset.frCall, true);
    }
  });

  async function openDmByUsername(username, startCall) {
    try {
      const dm = await call('createDm', { username });
      if (!SO.dms.some(x => x.channel_id === dm.channel_id)) SO.dms.unshift(dm);
      SO.section = 'dm';
      SO.activeChannelId = dm.channel_id;
      SO.activeDm = dm;
      show('squads');
      renderSquadRail();
      renderSquadStage(true);
      loadChannelMessages(dm.channel_id);
      if (startCall) {
        const vs = await call('joinVoice', { channelId: dm.channel_id, label: `DM · ${dm.peer.display_name || dm.peer.username}` });
        applyVoiceState(vs);
      }
    } catch (err) { toast(err.message, 'error'); }
  }

  function upsertFriend(entry) {
    if (!entry?.user) return;
    const idx = SO.friends.findIndex(f => f.user.id === entry.user.id);
    if (idx >= 0) SO.friends[idx] = entry;
    else SO.friends.unshift(entry);
  }

  /* ============================================================
     Squad Modals (Create Squad, Join, Invite, Album, Channel, DM, Post Clip)
     ============================================================ */
  function openCreateSquadModal() {
    const m = openModal({
      title: 'Create Squad',
      body: `<div class="form-stack">
        <label><span>Squad name</span><input class="field" id="mSqName" placeholder="e.g. Late Night Stack" maxlength="40" autofocus></label>
        <p class="field-error" id="mErr" hidden></p>
      </div>`,
      actions: [{ label: 'Cancel' }, { label: 'Create', kind: 'primary', run: submit }],
    });
    const inp = $('#mSqName', m.el), err = $('#mErr', m.el);
    inp.addEventListener('keydown', e => { if (e.key === 'Enter') submit(); });
    async function submit() {
      const name = inp.value.trim();
      if (!name) { err.textContent = 'Enter a squad name'; err.hidden = false; return; }
      m.busy = true;
      try {
        const detail = await call('createSquad', { name });
        SO.squads.push(detail.squad);
        SO.squadDetail = detail;
        SO.activeSquadId = detail.squad.id;
        SO.section = 'clips';
        SO.activeAlbumId = null;
        SO.squadClips = [];
        m.close();
        renderAllSocial();
        toast(`Created Squad “${detail.squad.name}”`, 'success');
      } catch (e) { err.textContent = e.message; err.hidden = false; }
      finally { m.busy = false; }
    }
  }

  function openJoinSquadModal() {
    const m = openModal({
      title: 'Join Squad',
      body: `<div class="form-stack">
        <label><span>Invite code</span><input class="field" id="mSqCode" placeholder="Paste squad invite code" maxlength="32" autofocus></label>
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
        SO.section = 'clips';
        SO.activeAlbumId = null;
        m.close();
        await loadSquadClips();
        renderAllSocial();
        toast(`Joined Squad “${detail.squad.name}”`, 'success');
      } catch (e) { err.textContent = e.message; err.hidden = false; }
      finally { m.busy = false; }
    }
  }

  function openInviteMemberModal() {
    const sq = SO.squadDetail?.squad;
    if (!sq) return;
    const m = openModal({
      title: `Invite to ${sq.name}`,
      body: `<div class="form-stack">
        <label><span>Add friend by @username</span><input class="field" id="mInvUser" placeholder="username" maxlength="32" autofocus></label>
        <div class="link-field" style="margin-top:4px">
          <input class="field" readonly value="${esc(sq.invite_code)}" aria-label="Invite code">
          <button class="btn" type="button" id="mCopyInv">${icon('copy')}Copy code</button>
        </div>
        <p class="field-error" id="mErr" hidden></p>
      </div>`,
      actions: [{ label: 'Close' }, { label: 'Add to Squad', kind: 'primary', run: submit }],
    });
    const inp = $('#mInvUser', m.el), err = $('#mErr', m.el);
    $('#mCopyInv', m.el).addEventListener('click', () => call('copyText', { text: sq.invite_code }).then(() => toast('Invite code copied', 'success')));
    inp.addEventListener('keydown', e => { if (e.key === 'Enter') submit(); });
    async function submit() {
      const username = inp.value.trim().replace(/^@/, '');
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
        renderSquadRail();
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
        renderSquadRail();
        toast(`Created ${kind === 'voice' ? 'voice' : '#' + ch.name} channel`, 'success');
      } catch (e) { err.textContent = e.message; err.hidden = false; }
      finally { m.busy = false; }
    }
  }

  function openNewDmModal() {
    const m = openModal({
      title: 'New Direct Message',
      body: `<div class="form-stack">
        <label><span>Friend's @username</span><input class="field" id="mDmUser" placeholder="username" maxlength="32" autofocus></label>
        <p class="field-error" id="mErr" hidden></p>
      </div>`,
      actions: [{ label: 'Cancel' }, { label: 'Message', kind: 'primary', run: submit }],
    });
    const inp = $('#mDmUser', m.el), err = $('#mErr', m.el);
    inp.addEventListener('keydown', e => { if (e.key === 'Enter') submit(); });
    async function submit() {
      const username = inp.value.trim().replace(/^@/, '');
      if (!username) { err.textContent = 'Enter a username'; err.hidden = false; return; }
      m.busy = true;
      try {
        m.close();
        await openDmByUsername(username, false);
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

  async function openPostClipModal(clip, trim) {
    if (!SO.user) {
      toast('Sign in to post clips to a Squad', 'info');
      navigateTo('squads');
      return;
    }
    if (!SO.squads.length) await loadSocialData();
    if (!SO.squads.length) {
      toast('Create or join a Squad first', 'info');
      navigateTo('squads');
      return;
    }

    const defaultSq = SO.activeSquadId || SO.squads[0].id;
    let detail = SO.squadDetail?.squad?.id === defaultSq ? SO.squadDetail : await call('getSquad', { squadId: defaultSq }).catch(() => null);

    const m = openModal({
      title: 'Post to Squad',
      cls: 'wide',
      body: `<div class="form-stack">
        <label><span>Title</span><input class="field" id="pcTitle" value="${esc(clip.title)}" maxlength="96" autofocus></label>
        <label><span>Squad</span><select class="field" id="pcSquad">${SO.squads.map(s => `<option value="${esc(s.id)}"${s.id === defaultSq ? ' selected' : ''}>${esc(s.name)}</option>`).join('')}</select></label>
        <label><span>Album (optional)</span><select class="field" id="pcAlbum"></select></label>
        <label><span>Also post in text channel (optional)</span><select class="field" id="pcChannel"></select></label>
        ${trim ? `<p class="muted" style="font-size:12px">Will upload your selected trim (${fmtDur(trim.start)} – ${fmtDur(trim.end)}).</p>` : ''}
        <p class="field-error" id="pcErr" hidden></p>
      </div>`,
      actions: [{ label: 'Cancel' }, { label: 'Post clip', kind: 'primary', run: submit }],
    });

    const fillSubSelects = d => {
      const albSel = $('#pcAlbum', m.el);
      const chSel = $('#pcChannel', m.el);
      const albs = d?.albums || [];
      const chs = (d?.channels || []).filter(c => c.kind === 'text');
      albSel.innerHTML = `<option value="">None (All Clips)</option>${albs.map(a => `<option value="${esc(a.id)}"${a.id === SO.activeAlbumId ? ' selected' : ''}>${esc(a.name)}</option>`).join('')}`;
      chSel.innerHTML = `<option value="">Don't post to chat</option>${chs.map(c => `<option value="${esc(c.id)}">#${esc(c.name)}</option>`).join('')}`;
    };
    fillSubSelects(detail);

    $('#pcSquad', m.el).addEventListener('change', async e => {
      try {
        detail = await call('getSquad', { squadId: e.target.value });
        fillSubSelects(detail);
      } catch {}
    });

    async function submit() {
      const title = $('#pcTitle', m.el).value.trim() || clip.title;
      const squadId = $('#pcSquad', m.el).value;
      const albumId = $('#pcAlbum', m.el).value || undefined;
      const channelId = $('#pcChannel', m.el).value || undefined;
      m.close();
      try {
        await flushAudioMix();
        const uploaded = await runJob('squadUpload', clip.id, 'postClipToSquad', {
          clipId: clip.id, squadId, albumId, channelId, title,
          start: trim?.start ?? 0, end: trim?.end ?? 0,
        }, { text: 'Posting to Squad…' });
        if (SO.activeSquadId === squadId) {
          SO.squadClips.unshift(uploaded);
          if (S.view === 'squads' && SO.section === 'clips') renderSquadStage();
        }
        toast('Posted clip to Squad!', 'success');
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
  E.voiceOutVol.addEventListener('input', () => {
    if (!SET.draft) return;
    SET.draft.voiceOutputVolume = clamp(+E.voiceOutVol.value, 0, 2);
    renderSettings();
  });
  E.setServerUrl.addEventListener('input', () => { if (SET.draft) { SET.draft.serverUrl = E.setServerUrl.value.trim(); renderSettings(); } });
  E.setAccountBtn.addEventListener('click', () => {
    if (SO.user) signOut();
    else navigateTo('squads');
  });
  E.checkUpdateBtn.addEventListener('click', () => {
    if (S.state?.update && !S.state.update.installing) {
      call('installUpdate').catch(e => toast(e.message, 'error'));
    } else {
      call('checkUpdate').catch(e => toast(e.message, 'error'));
    }
  });

  function renderSocialSettings(d, st) {
    loadAudioDevices();
    setDropLabel(E.voiceInputBtn, inputDevOpts(), d.voiceInputDevice ?? '', d.voiceInputDevice || 'System default');
    setDropLabel(E.voiceOutputBtn, outputDevOpts(), d.voiceOutputDevice ?? '', d.voiceOutputDevice || 'System default');
    E.pttKeyRow.hidden = !d.voicePushToTalk;
    if (document.activeElement !== E.voicePttKey) E.voicePttKey.value = d.voicePttKey || 'V';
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
     Real-time Events & Hooks from app.js
     ============================================================ */
  function applyVoiceState(vs) {
    if (!vs) return;
    SO.voice = vs;
    renderSidebarSocial();
    if (S.view === 'squads') {
      renderSquadRail();
      if (SO.section === 'dm') renderSquadStage(false);
    }
  }

  function renderAllSocial() {
    renderSidebarSocial();
    if (S.view === 'squads') renderSquadsView();
    if (S.view === 'friends') renderFriendsView();
  }

  window.__socialOnState = st => {
    if (st.account !== undefined) {
      const prevId = SO.user?.id || null;
      SO.user = st.account || null;
      if (SO.user && (!SO.initialDataLoaded || prevId !== SO.user.id)) {
        loadSocialData();
      }
    }
    if (st.voice) SO.voice = st.voice;
    renderSidebarSocial();
  };

  window.__socialOnView = view => {
    if ((view === 'squads' || view === 'friends') && !SO.user) {
      refreshServerHealth();
    }
    if (view === 'squads') {
      if (SO.user && !SO.initialDataLoaded) loadSocialData();
      renderSquadsView();
    } else if (view === 'friends') {
      if (SO.user && !SO.initialDataLoaded) loadSocialData();
      renderFriendsView();
    } else if (view === 'settings') {
      loadAudioDevices();
    }
  };

  window.__socialOnEvent = (event, data) => {
    if (event === 'authChanged') {
      SO.user = data?.user || null;
      if (SO.user) loadSocialData();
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
        if (S.view === 'squads' && (SO.section === 'channel' || SO.section === 'dm') && SO.activeChannelId === msg.channel_id) {
          renderSquadStage(true);
        }
        break;
      }
      case 'clip_posted': {
        if (ev.squad_id === SO.activeSquadId && ev.clip && !SO.squadClips.some(c => c.id === ev.clip.id)) {
          SO.squadClips.unshift(ev.clip);
          if (S.view === 'squads' && SO.section === 'clips') renderSquadStage();
        }
        break;
      }
      case 'album_updated': {
        if (ev.squad_id === SO.activeSquadId && SO.squadDetail) {
          const i = SO.squadDetail.albums.findIndex(a => a.id === ev.album.id);
          if (i >= 0) SO.squadDetail.albums[i] = ev.album;
          else SO.squadDetail.albums.push(ev.album);
          if (S.view === 'squads') renderSquadRail();
        }
        break;
      }
      case 'presence_updated': {
        for (const f of SO.friends) if (f.user.id === ev.user_id) f.user.online = !!ev.online;
        for (const dm of SO.dms) if (dm.peer.id === ev.user_id) dm.peer.online = !!ev.online;
        if (SO.squadDetail?.members) {
          for (const m of SO.squadDetail.members) if (m.user.id === ev.user_id) m.user.online = !!ev.online;
        }
        if (S.view === 'friends') renderFriendsView();
        if (S.view === 'squads') renderSquadRail();
        break;
      }
      case 'friend_updated': {
        if (ev.entry) {
          upsertFriend(ev.entry);
          if (ev.entry.status === 'pending_incoming') {
            toast(`Friend request from @${ev.entry.user.username}`, 'info');
          }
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
          toast(`${ev.invited_by} added you to Squad “${ev.squad.name}”`, 'success');
          renderAllSocial();
        }
        break;
      }
    }
  }

  window.__socialPostClip = openPostClipModal;
  window.__socialRenderSettings = renderSocialSettings;

  /* ============================================================
     Browser-Preview Mock API (for visual testing outside WebView2)
     ============================================================ */
  if (!isNative) {
    const now = Date.now();
    const mockUser = { id: 'u-filip', username: 'filip', display_name: 'Filip', avatar_color: '#e5484d', created_at: now - 864e5 * 20, online: true };
    const mockFendo = { id: 'u-fendo', username: 'fendo', display_name: 'Fendo', avatar_color: '#60a5fa', created_at: now - 864e5 * 12, online: true };
    const mockBajci = { id: 'u-bajci', username: 'bajciboss', display_name: 'Bajci', avatar_color: '#46d68f', created_at: now - 864e5 * 10, online: false };
    const mockSquad = { id: 'sq-1', name: 'Late Night Stack', invite_code: 'SZNSWCXN', icon_color: '#e5484d', owner_id: mockUser.id, created_at: now - 864e5 * 5, member_count: 3, clip_count: 2 };
    let signedIn = !location.hash.includes('loggedout');
    let voiceState = {
      connected: location.hash.includes('incall'),
      channelId: location.hash.includes('incall') ? 'vc-1' : null,
      channelLabel: location.hash.includes('incall') ? 'Ranked Comms' : null,
      muted: false, deafened: false, speaking: true, pingMs: 24,
      peers: [{ userId: mockFendo.id, username: 'fendo', displayName: 'Fendo', avatarColor: '#60a5fa', speakerId: 2, muted: false, deafened: false, speaking: true, localVolume: 1, localMuted: false }],
      rooms: [{ channel_id: 'vc-1', squad_id: 'sq-1', participants: [
        { user_id: mockFendo.id, username: 'fendo', display_name: 'Fendo', avatar_color: '#60a5fa', speaker_id: 2, muted: false, deafened: false, speaking: true },
      ] }],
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
    const mockMsgs = {
      'ch-1': [
        { id: 'm-1', channel_id: 'ch-1', author_id: mockFendo.id, author_name: 'Fendo', author_color: '#60a5fa', content: 'Hop in Ranked Comms, we need one more', created_at: now - 1800e3 },
        { id: 'm-2', channel_id: 'ch-1', author_id: mockUser.id, author_name: 'Filip', author_color: '#e5484d', content: 'Joining in 2 mins, just posted that Ascent 1v4 to the album', created_at: now - 900e3 },
      ],
    };
    let mockFriends = [
      { user: mockFendo, status: 'accepted', since: now - 864e5 * 10 },
      { user: mockBajci, status: 'accepted', since: now - 864e5 * 8 },
      { user: { id: 'u-muff', username: '2muff', display_name: '2muff', avatar_color: '#f0a43c', created_at: now, online: true }, status: 'pending_incoming', since: now - 3600e3 },
    ];

    window.__mockSocialApi = {
      serverHealth: () => ({ status: 'ok', version: '2.0.0' }),
      authLogin: ({ username }, _, ctx) => { signedIn = true; mockUser.username = username; mockUser.display_name = username; ctx.state.account = mockUser; ctx.state.wsConnected = true; return mockUser; },
      authRegister: ({ username, displayName }, _, ctx) => { signedIn = true; mockUser.username = username; mockUser.display_name = displayName || username; ctx.state.account = mockUser; ctx.state.wsConnected = true; return mockUser; },
      authLogout: (_, __, ctx) => { signedIn = false; ctx.state.account = null; ctx.state.wsConnected = false; return null; },
      listSquads: () => signedIn ? [mockSquad] : [],
      getSquad: () => ({
        squad: mockSquad,
        members: [
          { user: mockUser, role: 'owner', joined_at: now },
          { user: mockFendo, role: 'member', joined_at: now },
          { user: mockBajci, role: 'member', joined_at: now },
        ],
        channels: mockChannels,
        albums: mockAlbums,
        voice_states: voiceState.rooms,
      }),
      listSquadClips: (_, __, ctx) => [
        { id: 'sc-1', squad_id: 'sq-1', uploader_id: mockUser.id, uploader_name: 'Filip', uploader_color: '#e5484d', title: '1v4 clutch on Ascent', description: '', game: 'Valorant', duration: 45.2, width: 1920, height: 1080, size_bytes: 34_000_000, has_thumb: true, stream_url: '', thumb_url: ctx.thumb(340, 3), album_ids: ['alb-1'], reactions: [{ emoji: 'fire', count: 3, reacted_by_me: true }, { emoji: 'skull', count: 1, reacted_by_me: false }], comment_count: 2, created_at: now - 3600e3 * 4 },
        { id: 'sc-2', squad_id: 'sq-1', uploader_id: mockFendo.id, uploader_name: 'Fendo', uploader_color: '#60a5fa', title: 'Ceiling shot double tap', description: '', game: 'Rocket League', duration: 22.4, width: 1920, height: 1080, size_bytes: 18_500_000, has_thumb: true, stream_url: '', thumb_url: ctx.thumb(190, 5), album_ids: ['alb-1'], reactions: [{ emoji: 'clap', count: 2, reacted_by_me: false }], comment_count: 0, created_at: now - 3600e3 * 18 },
      ],
      listMessages: ({ channelId }) => mockMsgs[channelId] || [],
      sendMessage: ({ channelId, content }) => {
        const m = { id: 'm-' + Date.now(), channel_id: channelId, author_id: mockUser.id, author_name: mockUser.display_name, author_color: mockUser.avatar_color, content, created_at: Date.now() };
        (mockMsgs[channelId] ||= []).push(m);
        return m;
      },
      listDms: () => [{ channel_id: 'dm-1', peer: mockFendo, last_message: 'gg!', last_message_at: now - 1200e3 }],
      createDm: ({ username }) => ({ channel_id: 'dm-' + username, peer: mockFendo }),
      listFriends: () => mockFriends,
      searchUsers: ({ query }) => [{ id: 'u-q', username: query, display_name: query, avatar_color: '#a78bfa', created_at: now, online: true }],
      sendFriendRequest: ({ username }) => ({ user: { id: 'u-' + username, username, display_name: username, avatar_color: '#a78bfa', created_at: now, online: false }, status: 'pending_outgoing', since: Date.now() }),
      acceptFriend: ({ userId }) => { const f = mockFriends.find(x => x.user.id === userId); if (f) f.status = 'accepted'; return f; },
      removeFriend: ({ userId }) => { mockFriends = mockFriends.filter(x => x.user.id !== userId); return null; },
      listAudioDevices: () => ({ inputs: ['HyperX QuadCast', 'NVIDIA Broadcast'], outputs: ['SteelSeries Arctis Nova', 'Realtek Speakers'] }),
      joinVoice: ({ channelId, label }) => { voiceState = { ...voiceState, connected: true, channelId, channelLabel: label, pingMs: 22 }; return voiceState; },
      leaveVoice: () => { voiceState = { ...voiceState, connected: false, channelId: null, channelLabel: null }; return voiceState; },
      setVoiceMute: ({ muted }) => { voiceState.muted = muted; return voiceState; },
      setVoiceDeafen: ({ deafened }) => { voiceState.deafened = deafened; return voiceState; },
      toggleReaction: () => [{ emoji: 'fire', count: 4, reacted_by_me: true }],
      listClipComments: () => [{ id: 'cm-1', clip_id: 'sc-1', user_id: mockFendo.id, username: 'fendo', display_name: 'Fendo', avatar_color: '#60a5fa', content: 'Cleanest flick of the week', created_at: now - 1800e3 }],
      postClipComment: ({ content }) => ({ id: 'cm-' + Date.now(), user_id: mockUser.id, username: mockUser.username, display_name: mockUser.display_name, avatar_color: mockUser.avatar_color, content, created_at: Date.now() }),
      checkUpdate: () => null,
      installUpdate: () => null,
    };

    // Hydrate preview mock account immediately so preview mode shows full signed-in UI by default
    setTimeout(() => {
      if (signedIn && !SO.user) {
        SO.user = mockUser;
        if (S.state) { S.state.account = mockUser; S.state.wsConnected = true; }
        SO.voice = voiceState;
        loadSocialData();
      }
      renderSidebarSocial();
    }, 150);
  }
})();
