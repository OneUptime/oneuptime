package com.oneuptime.replay;

import android.graphics.Color;
import android.graphics.drawable.ColorDrawable;
import android.os.Build;
import android.view.SurfaceView;
import android.view.TextureView;
import android.view.View;
import android.view.ViewGroup;
import android.view.ViewTreeObserver;
import android.webkit.WebView;
import android.widget.Button;
import android.widget.EditText;
import android.widget.ImageView;
import android.widget.ScrollView;
import android.widget.TextView;

import androidx.annotation.NonNull;

import com.facebook.react.bridge.Arguments;
import com.facebook.react.bridge.Promise;
import com.facebook.react.bridge.ReactApplicationContext;
import com.facebook.react.bridge.ReactContextBaseJavaModule;
import com.facebook.react.bridge.UIManager;
import com.facebook.react.bridge.ReactMethod;
import com.facebook.react.bridge.UiThreadUtil;
import com.facebook.react.bridge.WritableArray;
import com.facebook.react.bridge.WritableMap;
import com.facebook.react.uimanager.RootView;
import com.facebook.react.uimanager.UIManagerHelper;

import java.lang.ref.WeakReference;
import java.lang.reflect.Method;
import java.util.Locale;

public final class OneUptimeReplayViewTreeModule extends ReactContextBaseJavaModule {
    private static final String REPLAY_MASK_TEST_ID = "oneuptime-replay-mask";
    private static final int MAX_TREE_DEPTH = 64;
    private static final int MAX_TREE_NODES = 5000;
    /* A tap signal's match is at most 200 characters; a longer testID never matches. */
    private static final int MAX_TAP_TEST_ID_LENGTH = 200;
    private static final int MAX_TAP_TEST_IDS = 32;

    /*
     * Reflection caches for React Native 0.81+ BackgroundStyleApplicator and
     * legacy RN 0.73-0.80 ReactViewBackgroundDrawable. Resolved ONCE at class
     * initialization so putVisualStyles() never performs Class.forName(),
     * getMethod(), or throws ReflectiveOperationException per view on the UI
     * thread at 2 Hz.
     */
    private static final boolean HAS_BACKGROUND_STYLE_APPLICATOR;
    private static final Method APPLICATOR_GET_BACKGROUND_COLOR;
    private static final Method APPLICATOR_GET_BORDER_WIDTH;
    private static final Method APPLICATOR_GET_BORDER_COLOR;
    private static final Method APPLICATOR_GET_BORDER_RADIUS;
    private static final Object LOGICAL_EDGE_ALL;
    private static final Object BORDER_RADIUS_ALL;
    private static volatile Method BORDER_RADIUS_RESOLVE_METHOD;
    private static volatile Class<?> BORDER_RADIUS_RESOLVE_CLASS;

    private static final boolean HAS_LEGACY_REACT_BACKGROUND;
    private static final Class<?> LEGACY_BACKGROUND_CLASS;
    private static final Method LEGACY_GET_COLOR;
    private static final Method LEGACY_GET_FULL_BORDER_WIDTH;
    private static final Method LEGACY_GET_BORDER_COLOR;
    private static final Method LEGACY_GET_FULL_BORDER_RADIUS;
    private static final int LEGACY_SPACING_ALL;

    static {
        boolean hasApplicator = false;
        Method applicatorBg = null;
        Method applicatorBorderWidth = null;
        Method applicatorBorderColor = null;
        Method applicatorBorderRadius = null;
        Object logicalEdgeAll = null;
        Object borderRadiusAll = null;
        Method resolveMethod = null;
        Class<?> resolveClass = null;

        try {
            Class<?> applicator = Class.forName(
                "com.facebook.react.uimanager.BackgroundStyleApplicator"
            );
            applicatorBg = applicator.getMethod(
                "getBackgroundColor",
                View.class
            );
            hasApplicator = true;

            try {
                Class<?> logicalEdge = Class.forName(
                    "com.facebook.react.uimanager.style.LogicalEdge"
                );
                logicalEdgeAll = findEnumConstant(logicalEdge, "ALL");
                if (logicalEdgeAll != null) {
                    applicatorBorderWidth = applicator.getMethod("getBorderWidth", View.class, logicalEdge);
                    applicatorBorderColor = applicator.getMethod("getBorderColor", View.class, logicalEdge);
                }
            } catch (ReflectiveOperationException | LinkageError | RuntimeException ignored) {
                /* Border getters unavailable on this RN build. */
            }

            try {
                Class<?> radiusProperty = Class.forName(
                    "com.facebook.react.uimanager.style.BorderRadiusProp"
                );
                borderRadiusAll = findEnumConstant(radiusProperty, "BORDER_RADIUS");
                if (borderRadiusAll != null) {
                    applicatorBorderRadius = applicator.getMethod("getBorderRadius", View.class, radiusProperty);
                }
                Class<?> lengthPercentage = Class.forName(
                    "com.facebook.react.uimanager.LengthPercentage"
                );
                resolveMethod = lengthPercentage.getMethod("resolve", float.class);
                resolveClass = lengthPercentage;
            } catch (ReflectiveOperationException | LinkageError | RuntimeException ignored) {
                /* Border radius getters unavailable on this RN build. */
            }
        } catch (ReflectiveOperationException | LinkageError | RuntimeException ignored) {
            /* RN before 0.81 uses the legacy drawable path below. */
        }

        HAS_BACKGROUND_STYLE_APPLICATOR = hasApplicator;
        APPLICATOR_GET_BACKGROUND_COLOR = applicatorBg;
        APPLICATOR_GET_BORDER_WIDTH = applicatorBorderWidth;
        APPLICATOR_GET_BORDER_COLOR = applicatorBorderColor;
        APPLICATOR_GET_BORDER_RADIUS = applicatorBorderRadius;
        LOGICAL_EDGE_ALL = logicalEdgeAll;
        BORDER_RADIUS_ALL = borderRadiusAll;
        BORDER_RADIUS_RESOLVE_METHOD = resolveMethod;
        BORDER_RADIUS_RESOLVE_CLASS = resolveClass;

        boolean hasLegacy = false;
        Class<?> legacyClass = null;
        Method legacyGetColor = null;
        Method legacyGetFullBorderWidth = null;
        Method legacyGetBorderColor = null;
        Method legacyGetFullBorderRadius = null;
        int legacySpacingAll = 8;

        try {
            legacyClass = Class.forName(
                "com.facebook.react.views.view.ReactViewBackgroundDrawable"
            );
            legacyGetColor = legacyClass.getMethod("getColor");
            legacyGetFullBorderWidth = legacyClass.getMethod("getFullBorderWidth");
            legacyGetBorderColor = legacyClass.getMethod("getBorderColor", int.class);
            legacyGetFullBorderRadius = legacyClass.getMethod("getFullBorderRadius");
            Class<?> spacing = Class.forName(
                "com.facebook.react.uimanager.Spacing"
            );
            legacySpacingAll = spacing.getField("ALL").getInt(null);
            hasLegacy = true;
        } catch (ReflectiveOperationException | LinkageError | RuntimeException ignored) {
            /* Legacy ReactViewBackgroundDrawable absent on RN 0.81+. */
        }

        HAS_LEGACY_REACT_BACKGROUND = hasLegacy;
        LEGACY_BACKGROUND_CLASS = legacyClass;
        LEGACY_GET_COLOR = legacyGetColor;
        LEGACY_GET_FULL_BORDER_WIDTH = legacyGetFullBorderWidth;
        LEGACY_GET_BORDER_COLOR = legacyGetBorderColor;
        LEGACY_GET_FULL_BORDER_RADIUS = legacyGetFullBorderRadius;
        LEGACY_SPACING_ALL = legacySpacingAll;
    }

    private static Object findEnumConstant(Class<?> enumClass, String name) {
        Object[] constants = enumClass.getEnumConstants();
        if (constants == null) {
            return null;
        }
        for (Object constant : constants) {
            if (name.equals(constant.toString())) {
                return constant;
            }
        }
        return null;
    }

    private static final class TraversalState {
        int visited = 0;
        int truncated = 0;
    }

    /*
     * Set by every draw of the window the watched replay root is in, and
     * cleared by a walk of captureViewTreeIfChanged (#12459). A change to
     * anything a walk reads - a view's position, size, visibility, alpha,
     * paint or children - invalidates that view, and the window draws
     * before it shows the change: a window that has not drawn since the
     * last walk still shows what that walk read. The listener holds the
     * flag alone, so a window it is left on never keeps this module or its
     * React context alive. Read and written on the UI thread only.
     */
    private static final class RedrawFlag implements ViewTreeObserver.OnDrawListener {
        boolean drawn = true;

        @Override
        public void onDraw() {
            drawn = true;
        }
    }

    private final RedrawFlag redrawFlag = new RedrawFlag();
    /* Weak: watching never keeps a replay root, or a window it left, alive. */
    private WeakReference<View> watchedRoot = new WeakReference<>(null);
    private WeakReference<ViewTreeObserver> watchedTreeObserver = new WeakReference<>(null);

    OneUptimeReplayViewTreeModule(ReactApplicationContext reactContext) {
        super(reactContext);
    }

    @NonNull
    @Override
    public String getName() {
        return "OneUptimeReplayViewTree";
    }

    /* The module is going away, on a reload: it stops watching the window. */
    @Override
    public void invalidate() {
        UiThreadUtil.runOnUiThread(this::stopWatchingRedraws);
        super.invalidate();
    }

    @ReactMethod
    public void captureViewTree(double rootTagValue, Promise promise) {
        final int rootTag = (int) rootTagValue;
        UiThreadUtil.runOnUiThread(() -> {
            try {
                View root = resolveReplayRoot(rootTag, promise);
                if (root != null) {
                    resolveTree(root, promise);
                }
            } catch (Throwable exception) {
                promise.reject("E_CAPTURE", "Unable to serialize the native view tree.", exception);
            }
        });
    }

    /*
     * The tree, as captureViewTree gives it, or { unchanged: true } when the
     * root's window has not drawn since this method last walked that root
     * (#12459): a screen nothing is changing is not walked, copied across
     * the bridge and diffed twice a second. A root not watched yet - the
     * first, another one, or the same one in a new window - is walked, and
     * watched from then on. captureViewTree leaves the watch alone.
     */
    @ReactMethod
    public void captureViewTreeIfChanged(double rootTagValue, Promise promise) {
        final int rootTag = (int) rootTagValue;
        UiThreadUtil.runOnUiThread(() -> {
            try {
                View root = resolveReplayRoot(rootTag, promise);
                if (root == null) {
                    return;
                }
                if (watchRedraws(root) && !redrawFlag.drawn) {
                    WritableMap unchanged = Arguments.createMap();
                    unchanged.putBoolean("unchanged", true);
                    promise.resolve(unchanged);
                    return;
                }
                if (resolveTree(root, promise)) {
                    /* Draws run on this thread too: none came during the walk. */
                    redrawFlag.drawn = false;
                }
            } catch (Throwable exception) {
                promise.reject("E_CAPTURE", "Unable to serialize the native view tree.", exception);
            }
        });
    }

    @ReactMethod
    public void getAppMetadata(Promise promise) {
        try {
            android.content.pm.PackageInfo packageInfo = getReactApplicationContext()
                .getPackageManager()
                .getPackageInfo(getReactApplicationContext().getPackageName(), 0);
            android.content.pm.ApplicationInfo applicationInfo =
                getReactApplicationContext().getApplicationInfo();
            WritableMap metadata = Arguments.createMap();
            metadata.putString(
                "appName",
                getReactApplicationContext().getPackageManager()
                    .getApplicationLabel(applicationInfo).toString()
            );
            metadata.putString(
                "appVersion",
                packageInfo.versionName == null ? "unknown" : packageInfo.versionName
            );
            metadata.putString("osName", "android");
            metadata.putString("osVersion", Build.VERSION.RELEASE);
            promise.resolve(metadata);
        } catch (Throwable exception) {
            promise.reject("E_METADATA", "Unable to read application metadata.", exception);
        }
    }

    @ReactMethod
    public void isTouchTargetPrivate(
        double targetTagValue,
        double replayRootTagValue,
        Promise promise
    ) {
        if (!isReactTag(targetTagValue) || !isReactTag(replayRootTagValue)) {
            promise.resolve(true);
            return;
        }

        final int targetTag = (int) targetTagValue;
        final int replayRootTag = (int) replayRootTagValue;
        UiThreadUtil.runOnUiThread(() -> {
            try {
                View target = resolveView(targetTag);
                View replayRoot = resolveView(replayRootTag);
                if (target == null || replayRoot == null) {
                    promise.resolve(true);
                    return;
                }

                View current = target;
                while (current != null) {
                    if (isReplayMask(current) || isOpaqueView(current)) {
                        promise.resolve(true);
                        return;
                    }
                    if (current == replayRoot) {
                        promise.resolve(false);
                        return;
                    }

                    android.view.ViewParent parent = current.getParent();
                    current = parent instanceof View ? (View) parent : null;
                }

                /* The event target was not a descendant of this replay root. */
                promise.resolve(true);
            } catch (Throwable ignored) {
                /* Privacy decisions fail closed on stale tags or renderer errors. */
                promise.resolve(true);
            }
        });
    }

    /*
     * The testIDs of the touched view and of the views around it, out to the
     * replay root, the touched one first: what the application's tap signals
     * are matched against in JavaScript, on the device, and never recorded.
     * Only the testID tag React Native sets is read - no text, content or
     * accessibility label - and nothing is offered for a target outside the
     * replay root or a tag that no longer resolves.
     */
    @ReactMethod
    public void touchTargetTestIds(
        double targetTagValue,
        double replayRootTagValue,
        Promise promise
    ) {
        if (!isReactTag(targetTagValue) || !isReactTag(replayRootTagValue)) {
            promise.resolve(Arguments.createArray());
            return;
        }

        final int targetTag = (int) targetTagValue;
        final int replayRootTag = (int) replayRootTagValue;
        UiThreadUtil.runOnUiThread(() -> {
            try {
                View target = resolveView(targetTag);
                View replayRoot = resolveView(replayRootTag);
                if (target == null || replayRoot == null) {
                    promise.resolve(Arguments.createArray());
                    return;
                }

                WritableArray testIds = Arguments.createArray();
                int found = 0;
                int depth = 0;
                View current = target;
                while (current != null && depth <= MAX_TREE_DEPTH) {
                    Object testId = current.getTag(com.facebook.react.R.id.react_test_id);
                    if (testId instanceof String && found < MAX_TAP_TEST_IDS) {
                        String value = (String) testId;
                        if (!value.isEmpty() && value.length() <= MAX_TAP_TEST_ID_LENGTH
                            && !REPLAY_MASK_TEST_ID.equals(value)) {
                            testIds.pushString(value);
                            found += 1;
                        }
                    }
                    if (current == replayRoot) {
                        promise.resolve(testIds);
                        return;
                    }

                    android.view.ViewParent parent = current.getParent();
                    current = parent instanceof View ? (View) parent : null;
                    depth += 1;
                }

                /* The event target was not a descendant of this replay root. */
                promise.resolve(Arguments.createArray());
            } catch (Throwable ignored) {
                /* A stale tag or a renderer error matches no tap signal. */
                promise.resolve(Arguments.createArray());
            }
        });
    }

    /* The replay root, or null once the promise is rejected for want of it. */
    private View resolveReplayRoot(int rootTag, Promise promise) {
        UIManager uiManager = UIManagerHelper.getUIManagerForReactTag(
            getReactApplicationContext(),
            rootTag
        );
        if (uiManager == null) {
            promise.reject("E_UI_MANAGER", "React Native UIManager is unavailable.");
            return null;
        }

        View root = uiManager.resolveView(rootTag);
        if (root == null) {
            promise.reject("E_ROOT_VIEW", "Replay root view was not found.");
        }
        return root;
    }

    /* Walks the root and resolves with its tree; false when it rejected. */
    private boolean resolveTree(View root, Promise promise) {
        int[] rootLocation = new int[2];
        root.getLocationOnScreen(rootLocation);
        TraversalState state = new TraversalState();
        WritableMap serialized = serializeView(
            root,
            rootLocation[0],
            rootLocation[1],
            0,
            true,
            state
        );
        if (serialized == null) {
            promise.reject("E_EMPTY_ROOT", "Replay root view could not be serialized.");
            return false;
        }
        serialized.putInt("truncatedNodes", state.truncated);
        promise.resolve(serialized);
        return true;
    }

    /*
     * Puts the redraw flag on the root's window, and says whether it was on
     * it already: only then does the flag tell anything about this root. A
     * root out of any window is walked every time, unwatched: an observer
     * taken from it then is a stand-in its window replaces on attach.
     */
    private boolean watchRedraws(View root) {
        ViewTreeObserver observer = root.getViewTreeObserver();
        if (watchedRoot.get() == root && watchedTreeObserver.get() == observer
            && observer.isAlive()) {
            return true;
        }
        stopWatchingRedraws();
        if (root.isAttachedToWindow() && observer.isAlive()) {
            observer.addOnDrawListener(redrawFlag);
            watchedRoot = new WeakReference<>(root);
            watchedTreeObserver = new WeakReference<>(observer);
        }
        return false;
    }

    private void stopWatchingRedraws() {
        ViewTreeObserver observer = watchedTreeObserver.get();
        if (observer != null && observer.isAlive()) {
            observer.removeOnDrawListener(redrawFlag);
        }
        watchedRoot = new WeakReference<>(null);
        watchedTreeObserver = new WeakReference<>(null);
        redrawFlag.drawn = true;
    }

    private WritableMap serializeView(
        View view,
        int rootX,
        int rootY,
        int depth,
        boolean isRoot,
        TraversalState state
    ) {
        if (depth > MAX_TREE_DEPTH || state.visited >= MAX_TREE_NODES) {
            state.truncated += 1;
            return null;
        }
        if (!isRoot && (view.getVisibility() != View.VISIBLE
            || view.getWidth() <= 0 || view.getHeight() <= 0)) {
            return null;
        }
        state.visited += 1;
        int[] location = new int[2];
        view.getLocationOnScreen(location);
        boolean masked = isReplayMask(view);
        String kind = classify(view, masked);
        boolean opaque = masked || "image".equals(kind) || "webview".equals(kind)
            || "canvas".equals(kind);

        WritableMap node = Arguments.createMap();
        node.putInt(
            "nativeId",
            view.getId() == View.NO_ID ? System.identityHashCode(view) : view.getId()
        );
        node.putString("kind", kind);
        node.putDouble("x", toDp(view, location[0] - rootX));
        node.putDouble("y", toDp(view, location[1] - rootY));
        node.putDouble("width", toDp(view, view.getWidth()));
        node.putDouble("height", toDp(view, view.getHeight()));
        node.putBoolean("masked", masked);
        node.putBoolean("opaque", opaque);
        if (isRoot) {
            View reactTouchRoot = findReactTouchRoot(view);
            if (reactTouchRoot != null) {
                int[] touchRootLocation = new int[2];
                reactTouchRoot.getLocationOnScreen(touchRootLocation);
                node.putDouble(
                    "touchOriginX",
                    toDp(view, location[0] - touchRootLocation[0])
                );
                node.putDouble(
                    "touchOriginY",
                    toDp(view, location[1] - touchRootLocation[1])
                );
            }
        }
        node.putDouble("opacity", view.getAlpha());
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.LOLLIPOP) {
            node.putDouble("zIndex", view.getZ());
        }
        putVisualStyles(view, node);

        WritableArray children = Arguments.createArray();
        if (!opaque && view instanceof ViewGroup) {
            ViewGroup group = (ViewGroup) view;
            for (int index = 0; index < group.getChildCount(); index += 1) {
                WritableMap child = serializeView(
                    group.getChildAt(index),
                    location[0],
                    location[1],
                    depth + 1,
                    false,
                    state
                );
                if (child != null) {
                    children.pushMap(child);
                }
            }
        }
        node.putArray("children", children);
        return node;
    }

    private boolean isReplayMask(View view) {
        Object testId = view.getTag(com.facebook.react.R.id.react_test_id);
        return REPLAY_MASK_TEST_ID.equals(testId);
    }

    private boolean isOpaqueView(View view) {
        String kind = classify(view, false);
        return "image".equals(kind) || "webview".equals(kind)
            || "canvas".equals(kind);
    }

    private View resolveView(int reactTag) {
        UIManager uiManager = UIManagerHelper.getUIManagerForReactTag(
            getReactApplicationContext(),
            reactTag
        );
        return uiManager == null ? null : uiManager.resolveView(reactTag);
    }

    private boolean isReactTag(double value) {
        return Double.isFinite(value) && value > 0 && value <= Integer.MAX_VALUE
            && value == Math.rint(value);
    }

    private View findReactTouchRoot(View view) {
        View current = view;
        while (current != null) {
            if (current instanceof RootView) {
                return current;
            }
            android.view.ViewParent parent = current.getParent();
            current = parent instanceof View ? (View) parent : null;
        }
        return null;
    }

    private String classify(View view, boolean masked) {
        if (masked) {
            return "masked";
        }
        if (view instanceof EditText) {
            return "input";
        }
        if (view instanceof Button) {
            return "button";
        }
        if (view instanceof TextView) {
            return "text";
        }
        String className = view.getClass().getName().toLowerCase(Locale.US);
        if (view instanceof ImageView || className.contains("reactimageview")
            || className.contains("draweeview")) {
            return "image";
        }
        if (view instanceof WebView || view.getClass().getName().contains("WebView")) {
            return "webview";
        }

        if (view instanceof SurfaceView || view instanceof TextureView
            || isNamedOpaqueSurface(className)) {
            return "canvas";
        }
        if (view instanceof ScrollView) {
            return "scroll";
        }
        if (!(view instanceof ViewGroup)) {
            /* Unknown leaf views may draw arbitrary private pixels themselves. */
            return view.getClass() == View.class ? "view" : "canvas";
        }
        if (((ViewGroup) view).getChildCount() == 0
            && !isKnownStructuralContainer(view)) {
            return "canvas";
        }
        return "view";
    }

    private boolean isNamedOpaqueSurface(String className) {
        return className.contains("skia") || className.contains("opengl")
            || className.contains("canvas") || className.contains("svg")
            || className.contains("mapview") || className.contains("camera")
            || className.contains("video") || className.contains("player")
            || className.contains("pdf") || className.contains("signature")
            || className.contains("drawing") || className.contains("paint")
            || className.contains("chart");
    }

    private boolean isKnownStructuralContainer(View view) {
        if (view instanceof RootView) {
            return true;
        }
        String className = view.getClass().getName();
        if (className.startsWith("android.") || className.startsWith("androidx.")) {
            return true;
        }

        Class<?> current = view.getClass();
        while (current != null) {
            String currentName = current.getName();
            if ("com.facebook.react.views.view.ReactViewGroup".equals(currentName)
                || "com.facebook.react.ReactRootView".equals(currentName)) {
                return true;
            }
            current = current.getSuperclass();
        }
        return false;
    }

    private String cssColor(int color) {
        return String.format(
            Locale.US,
            "#%02x%02x%02x%02x",
            Color.red(color),
            Color.green(color),
            Color.blue(color),
            Color.alpha(color)
        );
    }

    /*
     * RN 0.81 moved backgrounds and borders out of ColorDrawable. Cached
     * reflection keeps this library binary-compatible with 0.73-0.80 while
     * using the public 0.81+ BackgroundStyleApplicator getters without per-view
     * Class.forName or getMethod overhead on the Android UI thread.
     * Only visual paint values are requested; no props or content are read.
     */
    private void putVisualStyles(View view, WritableMap node) {
        Integer backgroundColor = null;
        if (view.getBackground() instanceof ColorDrawable) {
            backgroundColor = ((ColorDrawable) view.getBackground()).getColor();
        }

        Integer legacyBackgroundColor = readLegacyReactBackground(view, node);
        if (legacyBackgroundColor != null) {
            backgroundColor = legacyBackgroundColor;
        }

        if (HAS_BACKGROUND_STYLE_APPLICATOR) {
            try {
                if (APPLICATOR_GET_BACKGROUND_COLOR != null) {
                    Object reflectedBackground = APPLICATOR_GET_BACKGROUND_COLOR.invoke(
                        null,
                        view
                    );
                    if (reflectedBackground instanceof Number) {
                        backgroundColor = ((Number) reflectedBackground).intValue();
                    }
                }

                if (LOGICAL_EDGE_ALL != null && APPLICATOR_GET_BORDER_WIDTH != null) {
                    Object reflectedWidth = APPLICATOR_GET_BORDER_WIDTH.invoke(
                        null,
                        view,
                        LOGICAL_EDGE_ALL
                    );
                    if (reflectedWidth instanceof Number) {
                        double width = ((Number) reflectedWidth).doubleValue();
                        if (Double.isFinite(width) && width > 0) {
                            node.putDouble("borderWidth", width);
                            if (APPLICATOR_GET_BORDER_COLOR != null) {
                                Object reflectedColor = APPLICATOR_GET_BORDER_COLOR.invoke(
                                    null,
                                    view,
                                    LOGICAL_EDGE_ALL
                                );
                                if (reflectedColor instanceof Number) {
                                    node.putString(
                                        "borderColor",
                                        cssColor(((Number) reflectedColor).intValue())
                                    );
                                }
                            }
                        }
                    }
                }

                if (BORDER_RADIUS_ALL != null && APPLICATOR_GET_BORDER_RADIUS != null) {
                    Object radius = APPLICATOR_GET_BORDER_RADIUS.invoke(
                        null,
                        view,
                        BORDER_RADIUS_ALL
                    );
                    if (radius != null) {
                        Method resolveMethod = getCachedBorderRadiusResolveMethod(
                            radius.getClass()
                        );
                        if (resolveMethod != null) {
                            Object reflectedRadius = resolveMethod.invoke(
                                radius,
                                (float) toDp(
                                    view,
                                    Math.min(view.getWidth(), view.getHeight())
                                )
                            );
                            if (reflectedRadius instanceof Number) {
                                double radiusPx = ((Number) reflectedRadius).doubleValue();
                                if (Double.isFinite(radiusPx) && radiusPx > 0) {
                                    node.putDouble("borderRadius", radiusPx);
                                }
                            }
                        }
                    }
                }
            } catch (ReflectiveOperationException | LinkageError | RuntimeException ignored) {
                /* RN before the style getter API uses the legacy drawable fallback. */
            }
        }

        if (backgroundColor != null) {
            node.putString("backgroundColor", cssColor(backgroundColor));
        }
    }

    private static Method getCachedBorderRadiusResolveMethod(Class<?> radiusClass) {
        if (BORDER_RADIUS_RESOLVE_CLASS == radiusClass) {
            return BORDER_RADIUS_RESOLVE_METHOD;
        }
        try {
            Method method = radiusClass.getMethod("resolve", float.class);
            BORDER_RADIUS_RESOLVE_METHOD = method;
            BORDER_RADIUS_RESOLVE_CLASS = radiusClass;
            return method;
        } catch (ReflectiveOperationException | LinkageError | RuntimeException ignored) {
            BORDER_RADIUS_RESOLVE_METHOD = null;
            BORDER_RADIUS_RESOLVE_CLASS = radiusClass;
            return null;
        }
    }

    /*
     * RN 0.73-0.80 stores normal React view paint in
     * ReactViewBackgroundDrawable. Referencing that class directly would make
     * this package fail to load once RN removes it, so the compatibility path
     * checks the cached class and calls only its cached public visual getters.
     */
    private Integer readLegacyReactBackground(View view, WritableMap node) {
        if (!HAS_LEGACY_REACT_BACKGROUND || LEGACY_BACKGROUND_CLASS == null) {
            return null;
        }

        Object background = view.getBackground();
        if (background == null || background.getClass() != LEGACY_BACKGROUND_CLASS) {
            return null;
        }

        try {
            Object reflectedBackground = LEGACY_GET_COLOR.invoke(background);

            Object reflectedWidth = LEGACY_GET_FULL_BORDER_WIDTH.invoke(background);
            if (reflectedWidth instanceof Number) {
                double width = toDp(
                    view,
                    ((Number) reflectedWidth).doubleValue()
                );
                if (Double.isFinite(width) && width > 0) {
                    node.putDouble("borderWidth", width);

                    Object reflectedColor = LEGACY_GET_BORDER_COLOR.invoke(
                        background,
                        LEGACY_SPACING_ALL
                    );
                    if (reflectedColor instanceof Number) {
                        node.putString(
                            "borderColor",
                            cssColor(((Number) reflectedColor).intValue())
                        );
                    }
                }
            }

            Object reflectedRadius = LEGACY_GET_FULL_BORDER_RADIUS.invoke(background);
            if (reflectedRadius instanceof Number) {
                double radius = toDp(
                    view,
                    ((Number) reflectedRadius).doubleValue()
                );
                if (Double.isFinite(radius) && radius > 0) {
                    node.putDouble("borderRadius", radius);
                }
            }

            return reflectedBackground instanceof Number
                ? ((Number) reflectedBackground).intValue()
                : null;
        } catch (ReflectiveOperationException | LinkageError | RuntimeException ignored) {
            return null;
        }
    }

    private double toDp(View view, double pixels) {
        float density = view.getResources().getDisplayMetrics().density;
        return density > 0 ? pixels / density : pixels;
    }
}
