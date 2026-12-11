// Keep the launcher capability out of HTTP URLs, history and server logs.
(() => {
  const token = new URLSearchParams(location.hash.slice(1)).get('token');
  if (token) {
    sessionStorage.setItem('logbat.access', token);
    history.replaceState(null, '', location.pathname + location.search);
  }
  window.logbatRequest = (url, options) => {
    const headers = new Headers(options.headers);
    headers.set('X-Logbat-Token', sessionStorage.getItem('logbat.access') || '');
    return fetch(url, {...options, headers});
  };
})();
