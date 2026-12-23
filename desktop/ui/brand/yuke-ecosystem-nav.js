/* 与可 | YUKE 跨应用生态切换器
 * 零外部依赖轻脚本：读取 <body data-yuke-app="sau|xianyu|topic|scivis|gacha">
 * 挂载优先顺序：[data-yuke-eco-mount] -> 侧边栏底部 -> 页面右下角悬浮胶囊
 */
(function () {
  'use strict';

  if (window.__YUKE_ECO_NAV_INIT__) return;
  window.__YUKE_ECO_NAV_INIT__ = true;

  var APPS = [
    {
      id: 'xianyu',
      aliases: ['xianyu-hub'],
      name: '闲鱼中枢',
      desc: '商品管理与自动客服',
      port: '8090',
      url: 'http://127.0.0.1:8090',
      icon: 'box',
      kind: 'service'
    },
    {
      id: 'topic',
      aliases: ['yuke-topic-radar'],
      name: '选题雷达',
      desc: '全网热点追踪与灵感库',
      port: '8765',
      url: 'http://127.0.0.1:8765',
      icon: 'compass',
      kind: 'service'
    },
    {
      id: 'scivis',
      aliases: ['scivis-radar'],
      name: '科研雷达',
      desc: '期刊封面与视觉参考库（云端）',
      port: '',
      url: 'https://radar.yukesci.cn',
      icon: 'radar',
      kind: 'cloud'
    },
    {
      id: 'sau',
      aliases: ['social-auto-upload'],
      name: '多端发布',
      desc: '视频矩阵账号与定时分发',
      port: '5409',
      url: 'http://127.0.0.1:5409',
      icon: 'send',
      kind: 'service'
    },
    {
      id: 'gacha',
      aliases: ['earth-online-gacha', 'earth_online_gacha'],
      name: '地球抽签',
      desc: '今日灵感与随机决策器',
      port: '',
      url: 'file:///D:/AI/APP/Yuke/earth_online_gacha/index.html',
      icon: 'sparkles',
      kind: 'local'
    },
    {
      id: 'resource',
      aliases: ['yuke-resource-hub'],
      name: '资源库',
      desc: '本地网址、开源仓库与Skill收藏',
      port: '',
      url: 'file:///D:/AI/APP/Yuke/yuke-resource-hub/index.html',
      icon: 'bookmark',
      kind: 'local'
    },
    {
      id: 'wechat',
      aliases: ['yuke-wechat-desk'],
      name: '微信工作台',
      desc: '双引擎整理、报价回复与回访三账联动',
      port: '8768',
      url: 'http://127.0.0.1:8768',
      icon: 'message-square',
      kind: 'service'
    }
  ];

  // 内置 1.75px Lucide 线性图标 SVG 兜底表（即使宿主未加载 lucide.min.js 也可独立渲染）
  var ICON_PATHS = {
    grid: '<rect width="7" height="7" x="3" y="3" rx="1"/><rect width="7" height="7" x="14" y="3" rx="1"/><rect width="7" height="7" x="14" y="14" rx="1"/><rect width="7" height="7" x="3" y="14" rx="1"/>',
    activity: '<path d="M22 12h-2.48a2 2 0 0 0-1.93 1.46l-2.35 8.36a.25.25 0 0 1-.48 0L9.24 2.18a.25.25 0 0 0-.48 0l-2.35 8.36A2 2 0 0 1 4.49 12H2"/>',
    'message-square': '<path d="M21 15a2 2 0 0 1-2 2H7l-4 4V5a2 2 0 0 1 2-2h14a2 2 0 0 1 2 2z"/>',
    box: '<path d="M21 8a2 2 0 0 0-1-1.73l-7-4a2 2 0 0 0-2 0l-7 4A2 2 0 0 0 3 8v8a2 2 0 0 0 1 1.73l7 4a2 2 0 0 0 2 0l7-4A2 2 0 0 0 21 16Z"/><path d="m3.3 7 8.7 5 8.7-5"/><path d="M12 22V12"/>',
    compass: '<circle cx="12" cy="12" r="10"/><polygon points="16.24 7.76 14.12 14.12 7.76 16.24 9.88 9.88 16.24 7.76"/>',
    radar: '<path d="M19.07 4.93A10 10 0 0 0 6.99 3.34"/><path d="M4 6h.01"/><path d="M2.29 9.62A10 10 0 1 0 21.31 8.35"/><path d="M16.24 7.76A6 6 0 1 0 8.23 16.67"/><path d="M12 18h.01"/><path d="M17.99 11.66A6 6 0 0 1 15.77 16.67"/><circle cx="12" cy="12" r="2"/><path d="m13.41 10.59 5.66-5.66"/>',
    send: '<path d="M14.536 21.686a.5.5 0 0 0 .937-.024l6.5-19a.496.496 0 0 0-.635-.635l-19 6.5a.5.5 0 0 0-.024.937l7.93 3.18a2 2 0 0 1 1.112 1.11z"/><path d="m21.854 2.147-10.94 10.939"/>',
    sparkles: '<path d="M9.937 15.5A2 2 0 0 0 8.5 14.063l-6.135-1.582a.5.5 0 0 1 0-.962L8.5 9.936A2 2 0 0 0 9.937 8.5l1.582-6.135a.5.5 0 0 1 .963 0L14.063 8.5A2 2 0 0 0 15.5 9.937l6.135 1.581a.5.5 0 0 1 0 .964L15.5 14.063a2 2 0 0 0-1.437 1.437l-1.582 6.135a.5.5 0 0 1-.963 0z"/><path d="M20 3v4"/><path d="M22 5h-4"/><path d="M4 17v2"/><path d="M5 18H3"/>',
    bookmark: '<path d="m19 21-7-4-7 4V5a2 2 0 0 1 2-2h10a2 2 0 0 1 2 2v16z"/>',
    'external-link': '<path d="M15 3h6v6"/><path d="M10 14 21 3"/><path d="M18 13v6a2 2 0 0 1-2 2H5a2 2 0 0 1-2-2V8a2 2 0 0 1 2-2h6"/>',
    'chevron-up': '<path d="m18 15-6-6-6 6"/>',
    x: '<path d="M18 6 6 18"/><path d="m6 6 12 12"/>'
  };

  function makeIcon(name, size) {
    var s = size || 15;
    var svg = document.createElementNS('http://www.w3.org/2000/svg', 'svg');
    svg.setAttribute('viewBox', '0 0 24 24');
    svg.setAttribute('width', String(s));
    svg.setAttribute('height', String(s));
    svg.setAttribute('fill', 'none');
    svg.setAttribute('stroke', 'currentColor');
    svg.setAttribute('stroke-width', '1.75');
    svg.setAttribute('stroke-linecap', 'round');
    svg.setAttribute('stroke-linejoin', 'round');
    svg.setAttribute('aria-hidden', 'true');
    svg.classList.add('yuke-eco-svg');
    svg.innerHTML = ICON_PATHS[name] || ICON_PATHS.grid;
    return svg;
  }

  function detectCurrentApp() {
    var body = document.body;
    var attr = body ? (body.getAttribute('data-yuke-app') || '').trim().toLowerCase() : '';
    if (attr) {
      for (var i = 0; i < APPS.length; i++) {
        if (APPS[i].id === attr || APPS[i].aliases.indexOf(attr) !== -1) {
          return APPS[i].id;
        }
      }
    }
    var port = (window.location && window.location.port) || '';
    for (var j = 0; j < APPS.length; j++) {
      if (APPS[j].port && APPS[j].port === port) {
        return APPS[j].id;
      }
    }
    var href = (window.location && window.location.href || '').toLowerCase();
    if (href.indexOf('radar.yukesci.cn') !== -1 || href.indexOf('scivis.example.com') !== -1) return 'scivis';
    if (href.indexOf('earth_online_gacha') !== -1) return 'gacha';
    if (href.indexOf('yuke-resource-hub') !== -1) return 'resource';
    return '';
  }

  function injectStyles() {
    if (document.getElementById('yuke-eco-nav-styles')) return;
    var style = document.createElement('style');
    style.id = 'yuke-eco-nav-styles';
    style.textContent = [
      '.yuke-eco-root { position: relative; font-family: var(--yuke-font-sans, "Microsoft YaHei", "Microsoft YaHei UI", sans-serif); }',
      '.yuke-eco-root.is-floating { position: fixed; right: 18px; bottom: 18px; z-index: 9990; }',
      '.yuke-eco-trigger {',
      '  width: 100%; height: 36px; padding: 0 10px; border-radius: var(--yuke-control-radius, 6px);',
      '  display: inline-flex; align-items: center; justify-content: space-between; gap: 8px;',
      '  border: 1px solid var(--yuke-border, #E5E7EB);',
      '  background: var(--yuke-surface, #FFFFFF); color: var(--yuke-text, #111827);',
      '  font-family: var(--yuke-font-sans, "Microsoft YaHei", "Microsoft YaHei UI", sans-serif);',
      '  font-size: 12.5px; font-weight: 400; cursor: pointer;',
      '  box-shadow: var(--yuke-shadow-xs, 0 1px 2px rgba(17,24,39,0.04));',
      '  transition: background-color 140ms ease, border-color 140ms ease, transform 100ms ease, box-shadow 140ms ease;',
      '}',
      '.yuke-eco-root.is-floating .yuke-eco-trigger { width: auto; height: 36px; padding: 0 13px; border-radius: 999px; box-shadow: var(--yuke-shadow-md, 0 8px 24px rgba(17,24,39,0.10)); }',
      '.yuke-eco-trigger:hover { background: var(--yuke-surface-hover, #F5F5F4); border-color: var(--yuke-border-strong, #D1D5DB); }',
      '.yuke-eco-trigger:active { transform: scale(0.98); }',
      '.yuke-eco-trigger-left { display: inline-flex; align-items: center; gap: 7px; min-width: 0; }',
      '.yuke-eco-trigger-dot { width: 6px; height: 6px; border-radius: 50%; background: var(--yuke-accent, #0F766E); flex-shrink: 0; }',
      '.yuke-eco-chevron { color: var(--yuke-text-muted, #64748B); transition: transform 180ms cubic-bezier(0.22, 1, 0.36, 1); }',
      '.yuke-eco-root.is-open .yuke-eco-chevron { transform: rotate(180deg); }',
      '.yuke-sidebar.is-collapsed .yuke-eco-trigger-text, .yuke-sidebar.is-collapsed .yuke-eco-chevron, .yuke-wb-sidebar.is-collapsed .yuke-eco-trigger-text, .yuke-wb-sidebar.is-collapsed .yuke-eco-chevron, .sidebar.collapsed .yuke-eco-trigger-text, .sidebar.collapsed .yuke-eco-chevron { display: none; }',
      '.yuke-sidebar.is-collapsed .yuke-eco-trigger, .yuke-wb-sidebar.is-collapsed .yuke-eco-trigger, .sidebar.collapsed .yuke-eco-trigger { justify-content: center; padding: 0; }',
      '',
      '.yuke-eco-panel {',
      '  position: absolute; bottom: calc(100% + 8px); left: 0; width: 296px;',
      '  background: var(--yuke-popover-glass, rgba(255, 255, 255, 0.94));',
      '  backdrop-filter: blur(14px); -webkit-backdrop-filter: blur(14px);',
      '  border: 1px solid var(--yuke-glass-border, rgba(229, 231, 235, 0.9));',
      '  border-radius: 12px; padding: 10px; z-index: 9995;',
      '  box-shadow: var(--yuke-shadow-lg, 0 14px 36px rgba(17, 24, 39, 0.12));',
      '  opacity: 0; pointer-events: none; transform: translate3d(0, 6px, 0) scale(0.97);',
      '  transform-origin: bottom left;',
      '  transition: opacity 180ms cubic-bezier(0.22, 1, 0.36, 1), transform 180ms cubic-bezier(0.22, 1, 0.36, 1);',
      '}',
      '.yuke-eco-root.is-floating .yuke-eco-panel { left: auto; right: 0; transform-origin: bottom right; }',
      '.yuke-eco-root.is-open .yuke-eco-panel { opacity: 1; pointer-events: auto; transform: translate3d(0, 0, 0) scale(1); }',
      '',
      '.yuke-eco-head { display: flex; align-items: center; justify-content: space-between; padding: 2px 4px 8px; border-bottom: 1px solid var(--yuke-border, #E5E7EB); margin-bottom: 8px; }',
      '.yuke-eco-head-title { font-size: 12px; font-weight: 700; color: var(--yuke-text, #111827); display: inline-flex; align-items: center; gap: 6px; }',
      '.yuke-eco-head-sub { font-family: var(--yuke-font-sans, "Microsoft YaHei", "Microsoft YaHei UI", sans-serif); font-size: 10px; letter-spacing: 0.08em; color: var(--yuke-text-muted, #64748B); }',
      '.yuke-eco-list { display: flex; flex-direction: column; gap: 5px; }',
      '.yuke-eco-card {',
      '  display: flex; align-items: center; justify-content: space-between; gap: 10px;',
      '  padding: 8px 10px; border-radius: 8px; text-decoration: none;',
      '  border: 1px solid transparent; background: transparent;',
      '  color: var(--yuke-text, #111827); cursor: pointer;',
      '  transition: background-color 140ms ease, border-color 140ms ease, transform 100ms ease;',
      '}',
      '.yuke-eco-card:hover { background: var(--yuke-surface-hover, #F5F5F4); border-color: var(--yuke-border, #E5E7EB); }',
      '.yuke-eco-card:active { transform: scale(0.99); }',
      '.yuke-eco-card.is-current {',
      '  background: var(--yuke-accent-soft, #F0FDFA);',
      '  border-color: var(--yuke-accent-border, #99F6E4);',
      '}',
      '.yuke-eco-card-main { display: flex; align-items: center; gap: 9px; min-width: 0; }',
      '.yuke-eco-card-icon {',
      '  width: 28px; height: 28px; border-radius: 7px; flex-shrink: 0;',
      '  display: inline-flex; align-items: center; justify-content: center;',
      '  background: var(--yuke-surface-alt, #F3F4F6); color: var(--yuke-text-secondary, #475569);',
      '  border: 1px solid var(--yuke-border, #E5E7EB);',
      '}',
      '.yuke-eco-card.is-current .yuke-eco-card-icon {',
      '  background: var(--yuke-accent, #0F766E); color: var(--yuke-accent-contrast, #FFFFFF); border-color: transparent;',
      '}',
      '.yuke-eco-card-text { min-width: 0; display: flex; flex-direction: column; gap: 1px; }',
      '.yuke-eco-card-name { font-size: 13px; font-weight: 700; color: var(--yuke-text, #111827); line-height: 1.25; }',
      '.yuke-eco-card-desc { font-size: 11px; color: var(--yuke-text-muted, #64748B); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }',
      '.yuke-eco-card-meta { display: inline-flex; align-items: center; gap: 5px; flex-shrink: 0; }',
      '.yuke-eco-status {',
      '  display: inline-flex; align-items: center; gap: 4px; padding: 2px 7px; border-radius: 999px;',
      '  font-size: 11px; font-weight: 400; line-height: 1.2;',
      '  background: var(--yuke-surface-alt, #F3F4F6); color: var(--yuke-text-muted, #64748B);',
      '  border: 1px solid var(--yuke-border, #E5E7EB);',
      '}',
      '.yuke-eco-status-dot { width: 5px; height: 5px; border-radius: 50%; background: currentColor; }',
      '.yuke-eco-status.is-current { background: rgba(var(--yuke-accent-rgb, 15, 118, 110), 0.14); color: var(--yuke-accent, #0F766E); border-color: transparent; }',
      '.yuke-eco-status.is-online { background: var(--yuke-success-soft, rgba(5,150,105,0.1)); color: var(--yuke-success, #059669); border-color: transparent; }',
      '.yuke-eco-ext { color: var(--yuke-text-muted, #94A3B8); opacity: 0.7; }',
      '.yuke-eco-card:hover .yuke-eco-ext { opacity: 1; color: var(--yuke-accent, #0F766E); }',
      '@media (prefers-reduced-motion: reduce) {',
      '  .yuke-eco-panel, .yuke-eco-trigger, .yuke-eco-chevron, .yuke-eco-card { transition: none !important; }',
      '}'
    ].join('\n');
    document.head.appendChild(style);
  }

  function findMountTarget() {
    var explicit = document.querySelector('[data-yuke-eco-mount]');
    if (explicit) return { el: explicit, floating: false };

    var sidebarFooter = document.querySelector('.yuke-wb-sidebar-footer, .yuke-sidebar-footer, .sidebar-footer');
    if (sidebarFooter) return { el: sidebarFooter, floating: false };

    var sidebar = document.querySelector('.yuke-wb-sidebar, .yuke-sidebar, aside.sidebar, #sidebar');
    if (sidebar) {
      var footerWrap = document.createElement('div');
      footerWrap.className = sidebar.classList.contains('yuke-wb-sidebar') ? 'yuke-wb-sidebar-footer' : 'yuke-sidebar-footer';
      sidebar.appendChild(footerWrap);
      return { el: footerWrap, floating: false };
    }

    return { el: document.body, floating: true };
  }

  // 非阻塞轻探活：仅在用户点击展开矩阵时触发一次，无后端或跨协议拦截均静默降级为“本地服务”或“云端服务”
  function probeAppStatus(app, badgeEl, currentId) {
    if (app.id === currentId) {
      badgeEl.className = 'yuke-eco-status is-current';
      badgeEl.innerHTML = '<span class="yuke-eco-status-dot"></span><span>当前所在</span>';
      return;
    }
    var isCloud = app.kind === 'cloud';
    if (!isCloud && (app.kind === 'local' || !app.port)) {
      badgeEl.className = 'yuke-eco-status';
      badgeEl.innerHTML = '<span class="yuke-eco-status-dot"></span><span>本地应用</span>';
      return;
    }
    if (window.location && window.location.protocol === 'file:') {
      badgeEl.className = 'yuke-eco-status';
      badgeEl.innerHTML = '<span class="yuke-eco-status-dot"></span><span>' + (isCloud ? '云端服务' : '本地服务 :' + app.port) + '</span>';
      return;
    }
    if (typeof fetch !== 'function') return;

    var ctrl = typeof AbortController === 'function' ? new AbortController() : null;
    var timer = ctrl ? setTimeout(function () { ctrl.abort(); }, isCloud ? 2000 : 1000) : null;
    try {
      fetch(app.url + '/', {
        method: 'GET',
        mode: 'no-cors',
        cache: 'no-store',
        signal: ctrl ? ctrl.signal : undefined
      })
        .then(function () {
          if (timer) clearTimeout(timer);
          badgeEl.className = 'yuke-eco-status is-online';
          badgeEl.innerHTML = '<span class="yuke-eco-status-dot"></span><span>' + (isCloud ? '云端在线' : '在线 :' + app.port) + '</span>';
        })
        .catch(function () {
          if (timer) clearTimeout(timer);
          badgeEl.className = 'yuke-eco-status';
          badgeEl.innerHTML = '<span class="yuke-eco-status-dot"></span><span>' + (isCloud ? '云端服务' : '本地服务') + '</span>';
        });
    } catch (_e) {
      if (timer) clearTimeout(timer);
    }
  }

  function init() {
    if (!document.body || document.body.classList.contains('is-embedded')) return;
    injectStyles();

    var currentId = detectCurrentApp();
    var mount = findMountTarget();

    var root = document.createElement('div');
    root.className = 'yuke-eco-root' + (mount.floating ? ' is-floating' : '');

    var trigger = document.createElement('button');
    trigger.type = 'button';
    trigger.className = 'yuke-eco-trigger';
    trigger.setAttribute('aria-expanded', 'false');
    trigger.setAttribute('title', '与可生态矩阵切换');

    var triggerLeft = document.createElement('span');
    triggerLeft.className = 'yuke-eco-trigger-left';
    triggerLeft.appendChild(makeIcon('grid', 15));

    var triggerText = document.createElement('span');
    triggerText.className = 'yuke-eco-trigger-text';
    triggerText.textContent = '与可生态';
    triggerLeft.appendChild(triggerText);

    var chevron = makeIcon('chevron-up', 14);
    chevron.classList.add('yuke-eco-chevron');

    trigger.appendChild(triggerLeft);
    trigger.appendChild(chevron);

    var panel = document.createElement('div');
    panel.className = 'yuke-eco-panel';
    panel.setAttribute('role', 'dialog');
    panel.setAttribute('aria-label', '与可生态切换器');

    var head = document.createElement('div');
    head.className = 'yuke-eco-head';
    var headTitle = document.createElement('span');
    headTitle.className = 'yuke-eco-head-title';
    headTitle.appendChild(makeIcon('grid', 14));
    var titleLabel = document.createElement('span');
    titleLabel.textContent = '与可生态';
    headTitle.appendChild(titleLabel);

    var headSub = document.createElement('span');
    headSub.className = 'yuke-eco-head-sub';
    headSub.textContent = 'YUKE MATRIX';
    head.appendChild(headTitle);
    head.appendChild(headSub);

    var list = document.createElement('div');
    list.className = 'yuke-eco-list';

    var statusRefs = [];

    APPS.forEach(function (app) {
      var isCurrent = app.id === currentId;
      var card = document.createElement('a');
      card.className = 'yuke-eco-card' + (isCurrent ? ' is-current' : '');
      card.href = app.url;
      if (!isCurrent) {
        card.target = '_blank';
        card.rel = 'noopener noreferrer';
      }

      card.addEventListener('click', function (ev) {
        if (isCurrent) {
          ev.preventDefault();
          closePanel();
        }
      });

      var main = document.createElement('div');
      main.className = 'yuke-eco-card-main';

      var iconBox = document.createElement('span');
      iconBox.className = 'yuke-eco-card-icon';
      iconBox.appendChild(makeIcon(app.icon, 15));

      var textBox = document.createElement('div');
      textBox.className = 'yuke-eco-card-text';
      var nameEl = document.createElement('span');
      nameEl.className = 'yuke-eco-card-name';
      nameEl.textContent = app.name;
      var descEl = document.createElement('span');
      descEl.className = 'yuke-eco-card-desc';
      descEl.textContent = app.desc;
      textBox.appendChild(nameEl);
      textBox.appendChild(descEl);

      main.appendChild(iconBox);
      main.appendChild(textBox);

      var meta = document.createElement('div');
      meta.className = 'yuke-eco-card-meta';

      var badge = document.createElement('span');
      badge.className = 'yuke-eco-status' + (isCurrent ? ' is-current' : '');
      var defaultStatusText = app.kind === 'cloud' ? '云端服务' : (app.port ? '本地服务' : '本地应用');
      badge.innerHTML = isCurrent
        ? '<span class="yuke-eco-status-dot"></span><span>当前所在</span>'
        : '<span class="yuke-eco-status-dot"></span><span>' + defaultStatusText + '</span>';

      meta.appendChild(badge);
      if (!isCurrent) {
        var ext = makeIcon('external-link', 13);
        ext.classList.add('yuke-eco-ext');
        meta.appendChild(ext);
      }

      card.appendChild(main);
      card.appendChild(meta);
      list.appendChild(card);

      statusRefs.push({ app: app, badge: badge });
    });

    panel.appendChild(head);
    panel.appendChild(list);
    root.appendChild(panel);
    root.appendChild(trigger);
    mount.el.appendChild(root);

    var probedOnce = false;

    function openPanel() {
      root.classList.add('is-open');
      trigger.setAttribute('aria-expanded', 'true');
      if (!probedOnce) {
        probedOnce = true;
        statusRefs.forEach(function (item) {
          probeAppStatus(item.app, item.badge, currentId);
        });
      }
    }

    function closePanel() {
      root.classList.remove('is-open');
      trigger.setAttribute('aria-expanded', 'false');
    }

    trigger.addEventListener('click', function (ev) {
      ev.stopPropagation();
      if (root.classList.contains('is-open')) {
        closePanel();
      } else {
        openPanel();
      }
    });

    document.addEventListener('click', function (ev) {
      if (!root.contains(ev.target)) {
        closePanel();
      }
    });

    document.addEventListener('keydown', function (ev) {
      if (ev.key === 'Escape' && root.classList.contains('is-open')) {
        closePanel();
      }
    });
  }

  if (document.readyState === 'loading') {
    document.addEventListener('DOMContentLoaded', init);
  } else {
    init();
  }
})();
