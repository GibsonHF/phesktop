(function () {
  if (!/(^|\.)youtube(-nocookie)?\.com$/.test(location.hostname)) return;
  if (!/^\/embed\/[\w-]{11}/.test(location.pathname)) return;
  function recover() {
    var vars = window.ytcfg && window.ytcfg.get('PLAYER_VARS');
    var raw = vars && vars.embedded_player_response;
    if (typeof raw !== 'string') return;
    var playability;
    try {
      playability = JSON.parse(raw).previewPlayabilityStatus;
    } catch (e) {
      return;
    }
    var denied = playability && playability.errorCode === 'PLAYABILITY_ERROR_CODE_EMBEDDER_IDENTITY_DENIED';
    if (location.hostname === 'www.youtube-nocookie.com') {
      if (denied && document.referrer.indexOf('https://www.youtube.com/') === 0) location.reload();
      return;
    }
    var screen = playability && playability.errorScreen;
    var view = screen && screen.playerInterstitialRenderer && screen.playerInterstitialRenderer.content && screen.playerInterstitialRenderer.content.interstitialViewModel;
    var text = view && view.description && view.description.content;
    var blocked = playability && playability.status === 'UNPLAYABLE' && typeof text === 'string' && text.indexOf('feature=emb_err_woyt') !== -1;
    if (denied || blocked) {
      var target = new URL(location.href);
      target.hostname = 'www.youtube-nocookie.com';
      location.replace(target.href);
    }
  }
  if (document.readyState === 'complete') recover();
  else window.addEventListener('load', recover, { once: true });
})();
