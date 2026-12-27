/* 馨抚科技官网交互脚本 —— 无第三方依赖 */
(function () {
  'use strict';

  document.documentElement.classList.add('js');

  const $ = (sel, root) => (root || document).querySelector(sel);
  const $$ = (sel, root) => Array.from((root || document).querySelectorAll(sel));
  const reduceMotion = window.matchMedia && window.matchMedia('(prefers-reduced-motion: reduce)').matches;

  /* ---------- 顶部导航：滚动状态与移动端菜单 ---------- */
  const header = $('#site-header');
  const navToggle = $('#nav-toggle');
  const siteNav = $('#site-nav');
  const body = document.body;

  function onScrollHeader() {
    if (!header) return;
    header.classList.toggle('is-scrolled', window.scrollY > 10);
  }
  onScrollHeader();
  window.addEventListener('scroll', onScrollHeader, { passive: true });

  function setNavOpen(open) {
    if (!navToggle || !siteNav) return;
    body.classList.toggle('nav-open', open);
    navToggle.setAttribute('aria-expanded', open ? 'true' : 'false');
    navToggle.setAttribute('aria-label', open ? '关闭导航菜单' : '打开导航菜单');
  }

  if (navToggle && siteNav) {
    navToggle.addEventListener('click', () => {
      setNavOpen(!body.classList.contains('nav-open'));
    });
    $$('a', siteNav).forEach((a) => a.addEventListener('click', () => setNavOpen(false)));
    document.addEventListener('keydown', (e) => {
      if (e.key === 'Escape' && body.classList.contains('nav-open')) {
        setNavOpen(false);
        navToggle.focus();
      }
    });
    document.addEventListener('click', (e) => {
      if (!body.classList.contains('nav-open')) return;
      if (!siteNav.contains(e.target) && !navToggle.contains(e.target)) setNavOpen(false);
    });
    window.addEventListener('resize', () => {
      if (window.innerWidth > 920 && body.classList.contains('nav-open')) setNavOpen(false);
    });
  }

  /* ---------- 滚动显现 ---------- */
  const revealEls = $$('.reveal');
  if (reduceMotion || !('IntersectionObserver' in window)) {
    revealEls.forEach((el) => el.classList.add('is-visible'));
  } else {
    const io = new IntersectionObserver((entries) => {
      entries.forEach((entry) => {
        if (entry.isIntersecting) {
          entry.target.classList.add('is-visible');
          io.unobserve(entry.target);
        }
      });
    }, { threshold: 0.08, rootMargin: '0px 0px -6% 0px' });
    revealEls.forEach((el) => io.observe(el));
  }

  /* ---------- FAQ 手风琴：一次只展开一项 ---------- */
  const faqItems = $$('.faq-item');
  faqItems.forEach((item) => {
    item.addEventListener('toggle', () => {
      if (!item.open) return;
      faqItems.forEach((other) => {
        if (other !== item && other.open) other.open = false;
      });
    });
  });

  /* ---------- 复制经营范围原文 ---------- */
  const copyBtn = $('.copy-btn');
  if (copyBtn) {
    const targetSel = copyBtn.getAttribute('data-copy-target');
    const label = $('.copy-label', copyBtn);
    const originalLabel = label ? label.textContent : '复制原文';
    let resetTimer = null;

    const fallbackCopy = (text) => {
      const ta = document.createElement('textarea');
      ta.value = text;
      ta.setAttribute('readonly', '');
      ta.style.position = 'fixed';
      ta.style.top = '-1000px';
      ta.style.opacity = '0';
      document.body.appendChild(ta);
      ta.select();
      let ok = false;
      try { ok = document.execCommand('copy'); } catch (err) { ok = false; }
      document.body.removeChild(ta);
      return ok;
    };

    copyBtn.addEventListener('click', async () => {
      const target = $(targetSel);
      if (!target) return;
      const text = (target.innerText || target.textContent || '').trim();
      let ok = false;
      if (navigator.clipboard && window.isSecureContext) {
        try {
          await navigator.clipboard.writeText(text);
          ok = true;
        } catch (err) {
          ok = fallbackCopy(text);
        }
      } else {
        ok = fallbackCopy(text);
      }
      if (label) label.textContent = ok ? (copyBtn.getAttribute('data-copied-label') || '已复制') : '复制失败，请手动选择';
      copyBtn.classList.toggle('is-copied', ok);
      clearTimeout(resetTimer);
      resetTimer = setTimeout(() => {
        copyBtn.classList.remove('is-copied');
        if (label) label.textContent = originalLabel;
      }, 2200);
    });
  }

  /* ---------- 服务矩阵：快速定位当前高亮 ---------- */
  const jumpLinks = $$('.jump-inner a');
  if (jumpLinks.length && 'IntersectionObserver' in window) {
    const linkBySection = new Map();
    jumpLinks.forEach((a) => {
      const href = a.getAttribute('href') || '';
      if (!href.startsWith('#')) return;
      const section = document.getElementById(href.slice(1));
      if (section) linkBySection.set(section, a);
    });
    const spy = new IntersectionObserver((entries) => {
      entries.forEach((entry) => {
        if (!entry.isIntersecting) return;
        const active = linkBySection.get(entry.target);
        if (!active) return;
        jumpLinks.forEach((a) => a.classList.toggle('is-current', a === active));
      });
    }, { rootMargin: '-24% 0px -62% 0px', threshold: 0 });
    linkBySection.forEach((_, section) => spy.observe(section));
  }

  /* ---------- 联系表单 ---------- */
  const form = $('#contact-form');
  if (form) {
    const formIntro = $('#form-intro');
    const successPanel = $('#form-success');
    const successRef = $('#success-ref');
    const resetBtn = $('#form-reset');
    const submitBtn = $('#contact-submit');
    const submitLabel = $('.submit-label', submitBtn);
    const statusBox = $('#form-status');
    const messageInput = $('#message');
    const messageCount = $('#message-count');
    const phoneInput = $('#phone');
    const emailInput = $('#email');

    const fieldEls = {
      name: $('#name'),
      company: $('#company'),
      phone: phoneInput,
      email: emailInput,
      interest: $('#interest'),
      message: messageInput,
      consent: $('#consent')
    };
    let submitting = false;

    const runeLength = (str) => Array.from(str).length;
    const phonePattern = /^[0-9+() -]+$/;
    const emailPattern = /^[A-Za-z0-9._%+-]+@[A-Za-z0-9.-]+\.[A-Za-z]{2,}$/;

    function updateCount() {
      if (!messageInput || !messageCount) return;
      const len = runeLength(messageInput.value);
      messageCount.textContent = len + ' / 2000';
      messageCount.classList.toggle('is-near', len > 1800);
    }
    if (messageInput) {
      messageInput.addEventListener('input', updateCount);
      updateCount();
    }

    function setStatus(text, type) {
      if (!statusBox) return;
      if (!text) {
        statusBox.hidden = true;
        statusBox.textContent = '';
        statusBox.classList.remove('is-error', 'is-success');
        return;
      }
      statusBox.hidden = false;
      statusBox.textContent = text;
      statusBox.classList.toggle('is-error', type === 'error');
      statusBox.classList.toggle('is-success', type === 'success');
    }

    function clearError(key) {
      const err = form.querySelector('[data-error-for="' + key + '"]');
      if (err) err.textContent = '';
      const wrap = form.querySelector('.field[data-field="' + key + '"]');
      if (wrap) wrap.classList.remove('has-error');
      const input = fieldEls[key];
      if (input) input.removeAttribute('aria-invalid');
      if (key === 'contact') {
        ['phone', 'email'].forEach((k) => {
          const w = form.querySelector('.field[data-field="' + k + '"]');
          if (w) w.classList.remove('has-error');
          if (fieldEls[k]) fieldEls[k].removeAttribute('aria-invalid');
        });
      }
    }

    function clearAllErrors() {
      $$('.field-error', form).forEach((el) => { el.textContent = ''; });
      $$('.field', form).forEach((el) => el.classList.remove('has-error'));
      $$('[aria-invalid]', form).forEach((el) => el.removeAttribute('aria-invalid'));
    }

    function showErrors(errors) {
      clearAllErrors();
      let firstKey = null;
      Object.keys(errors).forEach((key) => {
        const err = form.querySelector('[data-error-for="' + key + '"]');
        if (err) err.textContent = errors[key];
        if (key === 'contact') {
          ['phone', 'email'].forEach((k) => {
            const w = form.querySelector('.field[data-field="' + k + '"]');
            if (w) w.classList.add('has-error');
            if (fieldEls[k]) fieldEls[k].setAttribute('aria-invalid', 'true');
          });
        } else {
          const wrap = form.querySelector('.field[data-field="' + key + '"]');
          if (wrap) wrap.classList.add('has-error');
          if (fieldEls[key]) fieldEls[key].setAttribute('aria-invalid', 'true');
        }
        if (key !== 'consent' && !firstKey) firstKey = key;
      });
      if (!firstKey && errors.consent) firstKey = 'consent';
      if (firstKey && fieldEls[firstKey] && typeof fieldEls[firstKey].focus === 'function') {
        fieldEls[firstKey].focus({ preventScroll: true });
        const wrap = form.querySelector('.field[data-field="' + firstKey + '"]');
        if (wrap && wrap.scrollIntoView) wrap.scrollIntoView({ behavior: reduceMotion ? 'auto' : 'smooth', block: 'center' });
      }
    }

    ['name', 'company', 'phone', 'email', 'interest', 'message'].forEach((key) => {
      const el = fieldEls[key];
      if (!el) return;
      const evt = el.tagName === 'SELECT' ? 'change' : 'input';
      el.addEventListener(evt, () => {
        clearError(key);
        if (key === 'phone' || key === 'email') clearError('contact');
        if (statusBox && !statusBox.hidden) setStatus('', '');
      });
    });
    if (fieldEls.consent) {
      fieldEls.consent.addEventListener('change', () => {
        clearError('consent');
        if (statusBox && !statusBox.hidden) setStatus('', '');
      });
    }

    function collect() {
      return {
        name: fieldEls.name.value.trim(),
        company: fieldEls.company.value.trim(),
        phone: fieldEls.phone.value.trim(),
        email: fieldEls.email.value.trim(),
        interest: fieldEls.interest.value,
        message: fieldEls.message.value.trim(),
        consent: fieldEls.consent.checked,
        website: $('#website-field') ? $('#website-field').value : ''
      };
    }

    function validate(data) {
      const errors = {};
      const nameLen = runeLength(data.name);
      if (nameLen === 0) errors.name = '请填写您的称呼。';
      else if (nameLen > 40) errors.name = '称呼请控制在 40 个字以内。';

      if (runeLength(data.company) > 100) errors.company = '公司或机构名称请控制在 100 个字以内。';

      if (data.phone) {
        const digits = (data.phone.match(/[0-9]/g) || []).length;
        if (runeLength(data.phone) > 24 || !phonePattern.test(data.phone) || digits < 6 || digits > 20) {
          errors.phone = '请填写有效的手机号码或固定电话。';
        }
      }
      if (data.email) {
        if (runeLength(data.email) > 120 || !emailPattern.test(data.email)) {
          errors.email = '请填写有效的电子邮箱地址。';
        }
      }
      if (!data.phone && !data.email) {
        errors.contact = '手机号与邮箱至少填写一项，方便我们与您联系。';
      }
      if (!data.interest) errors.interest = '请选择想咨询的方向。';

      const msgLen = runeLength(data.message);
      if (msgLen < 10) errors.message = '请再详细描述一下您的需求（至少 10 个字）。';
      else if (msgLen > 2000) errors.message = '需求描述请控制在 2000 个字以内。';

      if (!data.consent) errors.consent = '请先阅读并同意《隐私说明》。';
      return errors;
    }

    function setLoading(loading) {
      submitting = loading;
      if (!submitBtn) return;
      submitBtn.disabled = loading;
      submitBtn.classList.toggle('is-loading', loading);
      if (submitLabel) submitLabel.textContent = loading ? '正在提交…' : '提交需求';
    }

    function showSuccess(id) {
      form.reset();
      updateCount();
      clearAllErrors();
      setStatus('', '');
      if (successRef) successRef.textContent = id || '——';
      form.hidden = true;
      if (formIntro) formIntro.hidden = true;
      if (successPanel) {
        successPanel.hidden = false;
        const card = successPanel.closest('.contact-form-card');
        if (card && card.scrollIntoView) card.scrollIntoView({ behavior: reduceMotion ? 'auto' : 'smooth', block: 'center' });
        const heading = $('h2', successPanel);
        if (heading) {
          heading.setAttribute('tabindex', '-1');
          heading.focus({ preventScroll: true });
        }
      }
    }

    if (resetBtn) {
      resetBtn.addEventListener('click', () => {
        if (successPanel) successPanel.hidden = true;
        if (formIntro) formIntro.hidden = false;
        form.hidden = false;
        setLoading(false);
        if (fieldEls.name) fieldEls.name.focus();
      });
    }

    form.addEventListener('submit', async (e) => {
      e.preventDefault();
      if (submitting) return;
      const data = collect();
      const errors = validate(data);
      if (Object.keys(errors).length > 0) {
        showErrors(errors);
        setStatus('请检查表单中标出的内容。', 'error');
        return;
      }
      clearAllErrors();
      setStatus('', '');
      setLoading(true);

      const controller = new AbortController();
      const timeout = setTimeout(() => controller.abort(), 15000);
      try {
        const res = await fetch('/api/contact', {
          method: 'POST',
          headers: { 'Content-Type': 'application/json', 'Accept': 'application/json' },
          body: JSON.stringify(data),
          signal: controller.signal
        });
        let body = null;
        try { body = await res.json(); } catch (err) { body = null; }
        if (res.ok && body && body.ok) {
          showSuccess(body.id);
          return;
        }
        if (body && body.fields) showErrors(body.fields);
        setStatus((body && body.error) || '提交失败，请稍后重试。', 'error');
      } catch (err) {
        const aborted = err && err.name === 'AbortError';
        setStatus(aborted ? '请求超时，请检查网络后重试。' : '网络连接异常，请检查网络后重试。', 'error');
      } finally {
        clearTimeout(timeout);
        setLoading(false);
      }
    });
  }
})();
