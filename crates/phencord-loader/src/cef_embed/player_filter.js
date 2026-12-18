(function () {
  if (!/(^|\.)youtube(-nocookie)?\.com$/.test(location.hostname)) return;
  var marker = '__phencordPlayerFilter';
  if (window[marker]) return;
  window[marker] = true;
  var adFields = ['adPlacements', 'playerAds', 'adSlots'];
  var playerPath = '/youtubei/v1/player';
  var originalFetch = window.fetch;
  function stripAds(data) {
    var changed = false;
    adFields.forEach(function (field) {
      if (data && Object.prototype.hasOwnProperty.call(data, field)) {
        delete data[field];
        changed = true;
      }
    });
    return changed;
  }
  window.fetch = function (input, init) {
    var url = typeof input === 'string' ? input : input && input.url;
    var pending = originalFetch.call(this, input, init);
    if (!url || url.indexOf(playerPath) === -1) return pending;
    return pending.then(function (response) {
      return response.clone().json().then(function (data) {
        if (!stripAds(data)) return response;
        return new Response(JSON.stringify(data), {
          status: response.status,
          statusText: response.statusText,
          headers: response.headers
        });
      }, function () {
        return response;
      });
    });
  };
})();
