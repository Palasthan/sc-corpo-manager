import { useEffect, useRef } from 'react';

// Champ d'étoiles animé en arrière-plan (canvas fixe, derrière tout)
export default function Starfield() {
  const ref = useRef<HTMLCanvasElement>(null);

  useEffect(() => {
    const canvas = ref.current;
    if (!canvas) return;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;

    let w = (canvas.width = window.innerWidth);
    let h = (canvas.height = window.innerHeight);

    const stars = Array.from({ length: 240 }, () => ({
      x: Math.random() * w,
      y: Math.random() * h,
      r: Math.random() * 1.4 + 0.2,
      p: Math.random() * Math.PI * 2,
      s: 0.004 + Math.random() * 0.02,
      drift: Math.random() * 0.06 + 0.015,
      warm: Math.random() > 0.85,
    }));

    let raf = 0;
    const tick = () => {
      ctx.clearRect(0, 0, w, h);
      for (const st of stars) {
        st.p += st.s;
        st.y += st.drift;
        if (st.y > h + 2) {
          st.y = -2;
          st.x = Math.random() * w;
        }
        const a = 0.2 + 0.8 * Math.abs(Math.sin(st.p));
        ctx.globalAlpha = a;
        ctx.fillStyle = st.warm ? '#ffd9a0' : st.r > 1.1 ? '#d8f1ff' : '#7fb8ff';
        ctx.beginPath();
        ctx.arc(st.x, st.y, st.r, 0, Math.PI * 2);
        ctx.fill();
      }
      ctx.globalAlpha = 1;
      raf = requestAnimationFrame(tick);
    };
    raf = requestAnimationFrame(tick);

    const onResize = () => {
      w = canvas.width = window.innerWidth;
      h = canvas.height = window.innerHeight;
    };
    window.addEventListener('resize', onResize);
    return () => {
      cancelAnimationFrame(raf);
      window.removeEventListener('resize', onResize);
    };
  }, []);

  return <canvas ref={ref} className="starfield" aria-hidden="true" />;
}
