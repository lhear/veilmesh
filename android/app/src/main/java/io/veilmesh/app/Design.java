package io.veilmesh.app;

import android.content.Context;
import android.content.res.ColorStateList;
import android.graphics.*;
import android.graphics.drawable.*;
import android.view.*;
import android.widget.*;

final class Design {
  static final int PAPER = 0xfff5f6f0,
      INK = 0xff183b35,
      SUB = 0xff60726c,
      LINE = 0xffdce2d8,
      WHITE = 0xffffffff,
      FOREST = 0xff153f37,
      LIME = 0xffd2f696,
      GREEN = 0xff19634e,
      MINT = 0xffe3eddf;

  static int dp(Context c, float value) {
    return Math.round(c.getResources().getDisplayMetrics().density * value);
  }

  static GradientDrawable shape(Context c, int color, int radius, int stroke) {
    GradientDrawable d = new GradientDrawable();
    d.setColor(color);
    d.setCornerRadius(dp(c, radius));
    if (stroke != 0) d.setStroke(dp(c, 1), stroke);
    return d;
  }

  static void action(View v, Runnable r) {
    v.setOnClickListener(w -> r.run());
    v.setFocusable(true);
    v.setForeground(
        new RippleDrawable(
            ColorStateList.valueOf(0x22227254), null, shape(v.getContext(), WHITE, 16, 0)));
  }

  static TextView text(Context c, String s, int size, int color, boolean bold) {
    TextView t = new TextView(c);
    t.setText(s);
    t.setTextSize(size);
    t.setTextColor(color);
    t.setIncludeFontPadding(false);
    t.setTypeface(Typeface.create(bold ? "sans-serif-medium" : "sans-serif", Typeface.NORMAL));
    return t;
  }

  static class Glyph extends View {
    final String kind;
    final Paint pen = new Paint(1);
    private int color;

    void setColor(int color) {
      this.color = color;
      invalidate();
    }

    Glyph(Context c, String kind, int color) {
      super(c);
      this.kind = kind;
      this.color = color;
      setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
    }

    private void line(Canvas c, float... pairs) {
      Path p = new Path();
      p.moveTo(pairs[0], pairs[1]);
      for (int i = 2; i < pairs.length; i += 2) p.lineTo(pairs[i], pairs[i + 1]);
      c.drawPath(p, pen);
    }

    @Override
    public void onDraw(Canvas c) {
      float side = Math.min(getWidth(), getHeight());
      c.translate((getWidth() - side) / 2, (getHeight() - side) / 2);
      c.scale(side / 24, side / 24);
      pen.setColor(color);
      pen.setStrokeWidth(1.65f);
      pen.setStyle(Paint.Style.STROKE);
      pen.setStrokeJoin(Paint.Join.ROUND);
      pen.setStrokeCap(Paint.Cap.ROUND);
      switch (kind) {
        case "overview":
          c.drawRoundRect(3, 3, 10, 10, 1.5f, 1.5f, pen);
          c.drawRoundRect(14, 3, 21, 10, 1.5f, 1.5f, pen);
          c.drawRoundRect(3, 14, 10, 21, 1.5f, 1.5f, pen);
          c.drawRoundRect(14, 14, 21, 21, 1.5f, 1.5f, pen);
          break;
        case "nodes":
          line(c, 6, 16, 11, 8, 18, 15);
          c.drawCircle(5, 18, 3, pen);
          c.drawCircle(12, 5, 3, pen);
          c.drawCircle(19, 18, 3, pen);
          break;
        case "settings":
          line(c, 3, 7, 8, 7);
          line(c, 13, 7, 21, 7);
          c.drawCircle(10.5f, 7, 2.5f, pen);
          line(c, 3, 17, 13, 17);
          line(c, 18, 17, 21, 17);
          c.drawCircle(15.5f, 17, 2.5f, pen);
          break;
        case "connect":
          line(c, 12, 2, 12, 11);
          c.drawArc(3.5f, 3.5f, 20.5f, 20.5f, -55, 290, false, pen);
          break;
        case "arrow":
          line(c, 9, 5, 16, 12, 9, 19);
          break;
        case "shield":
          line(c, 12, 2, 20, 5, 19, 14, 16, 18, 12, 21, 8, 18, 5, 14, 4, 5, 12, 2);
          line(c, 8, 11, 11, 14, 16, 8);
          break;
        case "box":
          line(c, 12, 2, 21, 7, 21, 17, 12, 22, 3, 17, 3, 7, 12, 2);
          line(c, 3, 7, 12, 12, 21, 7);
          line(c, 12, 12, 12, 22);
          break;
        case "signal":
          c.drawCircle(12, 12, 2, pen);
          c.drawArc(5, 5, 19, 19, -55, 110, false, pen);
          c.drawArc(5, 5, 19, 19, 125, 110, false, pen);
          c.drawArc(1, 1, 23, 23, -45, 90, false, pen);
          c.drawArc(1, 1, 23, 23, 135, 90, false, pen);
          break;
        case "file":
          line(c, 6, 2, 15, 2, 19, 6, 19, 21, 6, 21, 6, 2);
          line(c, 14, 2, 14, 7, 19, 7);
          line(c, 9, 12, 16, 12);
          line(c, 9, 16, 14, 16);
          break;
        case "help":
          c.drawCircle(12, 12, 9, pen);
          line(c, 12, 11, 12, 16);
          c.drawCircle(12, 7.5f, .55f, pen);
          break;
      }
    }
  }

  // Contours are drawn in dp so the illustration remains sharp on high-density screens.
  static class Contours extends View {
    Paint p = new Paint(1);

    Contours(Context c) {
      super(c);
      setImportantForAccessibility(IMPORTANT_FOR_ACCESSIBILITY_NO);
    }

    @Override
    protected void onDraw(Canvas c) {
      float density = getResources().getDisplayMetrics().density;
      c.scale(density, density);
      float w = getWidth() / density;
      c.translate(w - 18, 9);
      c.rotate(-29);
      p.setStyle(Paint.Style.STROKE);
      p.setStrokeWidth(.85f);
      p.setColor(0x446caa84);
      for (int j = 0; j < 16; j++) {
        Path path = new Path();
        for (int i = 0; i <= 120; i++) {
          double a = 2 * Math.PI * i / 120,
              r = (17 + j * 6.1) * (1 + .115 * Math.cos(3 * a + .3) + .08 * Math.sin(2 * a));
          float x = (float) (Math.cos(a) * r * 1.14), y = (float) (Math.sin(a) * r * .78);
          if (i == 0) path.moveTo(x, y);
          else path.lineTo(x, y);
        }
        path.close();
        c.drawPath(path, p);
      }
      p.setStyle(Paint.Style.FILL);
      p.setColor(0xffccec9e);
      c.drawCircle(-34, 31, 3, p);
      p.setStyle(Paint.Style.STROKE);
      p.setColor(0x77ccec9e);
      c.drawCircle(-34, 31, 6, p);
    }
  }
}
