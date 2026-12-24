// Layer form: tests the SQL filter against the database, on demand and before
// saving. The server checks it again on save; doing it here first keeps the
// user on the form, with everything they typed, when the filter is broken.
(function () {
  const ENDPOINT = '/admin/database/filter_test';
  const filter = document.getElementById('filter');
  const form = filter.form;
  const button = document.getElementById('filter-test-button');
  const result = document.getElementById('filter-test-result');

  // Answers to anything but the latest request are dropped, so a slow one
  // never describes a filter that has been edited since.
  let latest = 0;
  let checking = false;
  let checked = false;

  // While a save waits for its check, the filter can't change under it.
  function setChecking(value) {
    checking = value;
    button.disabled = value;
    filter.readOnly = value;
  }

  function clearResult() {
    latest += 1;
    result.textContent = '';
  }

  function showMessage(text) {
    result.innerHTML = '<p class="help is-info"></p>';
    result.firstChild.textContent = text;
  }

  // Resolves to the outcome shown, 'failed' when the server couldn't answer,
  // 'expired' without a session, or 'stale' when the form changed meanwhile.
  async function runTest(withCount) {
    clearResult();
    const request = latest;
    const body = new URLSearchParams();
    for (const name of ['database_id', 'schema', 'table', 'category', 'name', 'filter']) {
      const field = form.elements[name];
      body.set(name, field ? field.value : '');
    }
    if (withCount) {
      body.set('count', 'true');
    }
    showMessage(result.dataset.testing);

    let outcome = 'failed';
    let html = '';
    try {
      const response = await fetch(ENDPOINT, { method: 'POST', body });
      if (response.ok) {
        html = await response.text();
        // Without a session the answer is the login page instead.
        const match = html.match(/^\s*<div data-filter-outcome="(\w+)"/);
        outcome = match ? match[1] : 'expired';
      }
    } catch (error) {
      console.warn('filter test failed:', error);
    }

    if (request !== latest) {
      return 'stale';
    }
    if (outcome === 'failed') {
      showMessage(result.dataset.unchecked);
    } else if (outcome === 'expired') {
      showMessage(result.dataset.expired);
    } else {
      result.innerHTML = html;
      result.querySelectorAll('[data-count]').forEach((el) => {
        el.textContent = Number(el.textContent).toLocaleString();
      });
    }
    return outcome;
  }

  button.addEventListener('click', () => {
    if (form.elements.table.reportValidity()) {
      runTest(true);
    }
  });

  form.addEventListener('input', (event) => {
    if (event.target === filter && !checking) {
      clearResult();
    }
  });
  form.addEventListener('change', (event) => {
    if (!checking && ['database_id', 'schema', 'table'].includes(event.target.name)) {
      clearResult();
    }
  });

  form.addEventListener('submit', async (event) => {
    if (checked || filter.value.trim() === '') {
      return;
    }
    // Stopped here so the page doesn't get its "saved" toast ready yet.
    event.preventDefault();
    event.stopPropagation();
    if (checking) {
      return;
    }

    setChecking(true);
    const outcome = await runTest(false);
    setChecking(false);
    // Submitting without a session would lose everything typed.
    if (outcome === 'invalid' || outcome === 'expired') {
      filter.focus();
      return;
    }
    if (outcome === 'unchecked') {
      form.dataset.toast = 'saved-filter-unchecked';
    } else {
      delete form.dataset.toast;
    }
    checked = true;
    form.requestSubmit();
    checked = false;
  });
})();
