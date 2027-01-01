// AppKit glue for src/platform/macos.rs. Compile with ARC and blocks enabled.
// AppKit operations stay on the Slint main thread. AX IPC runs on a worker,
// with at most one request per panel in flight. Migration uses Foundation only.

#import <AppKit/AppKit.h>
#import <ApplicationServices/ApplicationServices.h>
#import <Carbon/Carbon.h>
#import <CoreGraphics/CoreGraphics.h>
#import <QuartzCore/QuartzCore.h>
#import <Security/Security.h>
#import <ServiceManagement/ServiceManagement.h>
#import <dispatch/dispatch.h>
#include <errno.h>
#include <fcntl.h>
#include <mach-o/fat.h>
#include <mach-o/loader.h>
#include <math.h>
#include <stddef.h>
#include <stdint.h>
#include <stdlib.h>
#include <string.h>
#include <sys/stat.h>
#include <unistd.h>

typedef struct {
    int32_t x, y;
    uint32_t width, height;
} CPRect;

typedef struct {
    CPRect frame, sidebar;
    double titlebar;
    uint8_t measured;
} CPReading;

_Static_assert(sizeof(CPRect) == 16 && sizeof(CPReading) == 48, "Unexpected Rust bridge layout");
_Static_assert(offsetof(CPReading, measured) == 40, "Unexpected sidebar flag offset");

// Round inward. In particular, leave the native sidebar resize handle exposed.
static CPRect CPPoints(CGRect rect) {
    CGFloat x = ceil(CGRectGetMinX(rect)), y = ceil(CGRectGetMinY(rect));
    return (CPRect){(int32_t)x, (int32_t)y,
                    (uint32_t)fmax(0, floor(CGRectGetMaxX(rect)) - x),
                    (uint32_t)fmax(0, floor(CGRectGetMaxY(rect)) - y)};
}

static NSTimeInterval CPNow(void) {
    return NSProcessInfo.processInfo.systemUptime;
}

// Only use codex:// handlers matching the desktop application's bundle family.
static NSArray<NSURL *> *CPClients(void) {
    NSURL *probe = [NSURL URLWithString:@"codex://threads/new"];
    NSMutableArray<NSURL *> *result = [NSMutableArray array];
    for (NSURL *url in [NSWorkspace.sharedWorkspace URLsForApplicationsToOpenURL:probe]) {
        NSBundle *bundle = [NSBundle bundleWithURL:url];
        if (![bundle.bundleIdentifier.lowercaseString hasPrefix:@"com.openai."]) continue;
        NSString *name = url.URLByDeletingPathExtension.lastPathComponent.lowercaseString;
        NSString *exe = bundle.executableURL.lastPathComponent.lowercaseString;
        if ([name isEqualToString:@"codex"] || [name isEqualToString:@"chatgpt"] ||
            [exe isEqualToString:@"codex"] || [exe isEqualToString:@"chatgpt"]) {
            [result addObject:url.URLByResolvingSymlinksInPath];
        }
    }
    return result;
}

static NSRunningApplication *CPFindClient(void) {
    NSArray<NSURL *> *clients = CPClients();
    NSRunningApplication *fallback = nil;
    for (NSRunningApplication *app in NSWorkspace.sharedWorkspace.runningApplications) {
        if (app.terminated || app.activationPolicy != NSApplicationActivationPolicyRegular ||
            !app.bundleURL || ![clients containsObject:app.bundleURL.URLByResolvingSymlinksInPath]) continue;
        if (app.active) return app;
        if (!fallback || fallback.hidden) fallback = app;
    }
    return fallback;
}

// Code Signing Services may describe the nested tool by its bundle URL.
// In both forms the signature must name the exact executable we'll return.
static BOOL CPToolPathMatches(SecStaticCodeRef code, NSURL *cli, NSURL *inner) {
    CFURLRef location = NULL;
    if (SecCodeCopyPath(code, kSecCSDefaultFlags, &location) != errSecSuccess) return NO;
    NSURL *path = CFBridgingRelease(location);
    if (![path.path isEqualToString:cli.path] && !(inner && [path.path isEqualToString:inner.path])) return NO;
    CFDictionaryRef info = NULL;
    if (SecCodeCopySigningInformation(code, kSecCSDefaultFlags, &info) != errSecSuccess) return NO;
    NSDictionary *signing = CFBridgingRelease(info);
    NSURL *executable = signing[(__bridge NSString *)kSecCodeInfoMainExecutable];
    return [executable isKindOfClass:NSURL.class] && executable.isFileURL &&
           [executable.path isEqualToString:cli.path];
}

// Bundle metadata and URL handler registration alone are not evidence of
// identity. Validate both the live process and the bundled CLI against
// OpenAI's Developer ID, and require the signed paths to match our candidate.
// https://help.openai.com/en/articles/20001159
static BOOL CPTrustedCLI(pid_t pid, NSURL *root, NSURL *cli, NSURL *inner) {
    SecRequirementRef requirement = NULL;
    SecCodeRef running = NULL;
    SecStaticCodeRef bundle = NULL, tool = NULL;
    CFURLRef bundleURL = NULL;
    NSDictionary *identity = @{(__bridge NSString *)kSecGuestAttributePid: @(pid)};
    CFStringRef signing = CFSTR("anchor apple generic "
        "and certificate 1[field.1.2.840.113635.100.6.2.6] exists "
        "and certificate leaf[field.1.2.840.113635.100.6.1.13] exists "
        "and certificate leaf[subject.OU] = \"2DC432GLL2\"");
    const SecCSFlags flags = kSecCSDefaultFlags;
    BOOL trusted =
        SecRequirementCreateWithString(signing, flags, &requirement) == errSecSuccess &&
        SecCodeCopyGuestWithAttributes(NULL, (__bridge CFDictionaryRef)identity, flags, &running) == errSecSuccess &&
        SecCodeCheckValidity(running, flags, requirement) == errSecSuccess &&
        SecCodeCopyStaticCode(running, flags, &bundle) == errSecSuccess &&
        SecCodeCopyPath(bundle, flags, &bundleURL) == errSecSuccess &&
        [((__bridge NSURL *)bundleURL).URLByResolvingSymlinksInPath.path isEqualToString:root.path] &&
        SecStaticCodeCreateWithPath((__bridge CFURLRef)cli, flags, &tool) == errSecSuccess &&
        SecStaticCodeCheckValidity(tool, kSecCSCheckAllArchitectures | kSecCSStrictValidate,
                                   requirement) == errSecSuccess &&
        CPToolPathMatches(tool, cli, inner);
    if (bundleURL) CFRelease(bundleURL);
    if (tool) CFRelease(tool);
    if (bundle) CFRelease(bundle);
    if (running) CFRelease(running);
    if (requirement) CFRelease(requirement);
    return trusted;
}

// Keep the unclipped Quartz frame for matching AX, even on secondary screens.
// No window titles or image data are needed.
static CGWindowID CPVisibleWindow(NSRunningApplication *app, CGRect *frame) {
    if (!app || app.terminated || app.hidden) return kCGNullWindowID;
    NSArray<NSScreen *> *screens = NSScreen.screens;
    if (!screens.count) return kCGNullWindowID;
    NSArray *windows = CFBridgingRelease(CGWindowListCopyWindowInfo(
        kCGWindowListOptionOnScreenOnly | kCGWindowListExcludeDesktopElements, kCGNullWindowID));
    for (NSDictionary *row in windows) {
        if ([row[(__bridge NSString *)kCGWindowOwnerPID] intValue] != app.processIdentifier ||
            [row[(__bridge NSString *)kCGWindowLayer] intValue] != 0) continue;
        NSDictionary *bounds = row[(__bridge NSString *)kCGWindowBounds];
        CGRect rect;
        if (!bounds || !CGRectMakeWithDictionaryRepresentation((__bridge CFDictionaryRef)bounds, &rect) ||
            rect.size.width < 400 || rect.size.height < 280) continue;
        NSRect appKit = NSMakeRect(rect.origin.x, NSMaxY(screens.firstObject.frame) - CGRectGetMaxY(rect),
                                   rect.size.width, rect.size.height);
        for (NSScreen *screen in screens) {
            if (!NSIntersectsRect(screen.frame, appKit)) continue;
            *frame = rect;
            return [row[(__bridge NSString *)kCGWindowNumber] unsignedIntValue];
        }
    }
    return kCGNullWindowID;
}

#pragma mark - Read-only AX geometry

typedef NS_ENUM(uint8_t, CPVisibility) {
    CPUnknown = 0, CPHidden, CPMeasured, CPCovered
};

typedef struct {
    CPVisibility kind;
    CGFloat width, top, bottom;
} CPMeasurement;

static BOOL CPElement(id object) {
    return object && CFGetTypeID((__bridge CFTypeRef)object) == AXUIElementGetTypeID();
}

static id CPAttribute(id node, CFStringRef name) {
    if (!CPElement(node)) return nil;
    AXUIElementRef element = (__bridge AXUIElementRef)node;
    AXUIElementSetMessagingTimeout(element, 0.12f);
    CFTypeRef result = NULL;
    if (AXUIElementCopyAttributeValue(element, name, &result) != kAXErrorSuccess) return nil;
    return CFBridgingRelease(result);
}

static BOOL CPReadValue(id object, AXValueType type, void *value) {
    return object && CFGetTypeID((__bridge CFTypeRef)object) == AXValueGetTypeID() &&
           AXValueGetValue((__bridge AXValueRef)object, type, value);
}

static BOOL CPBounds(id node, CGRect *out) {
    CGRect box;
    if (!CPReadValue(CPAttribute(node, CFSTR("AXFrame")), kAXValueCGRectType, &box)) {
        if (!CPReadValue(CPAttribute(node, kAXPositionAttribute), kAXValueCGPointType, &box.origin) ||
            !CPReadValue(CPAttribute(node, kAXSizeAttribute), kAXValueCGSizeType, &box.size)) return NO;
    }
    if (CGRectIsEmpty(box) || !isfinite(box.origin.x) || !isfinite(box.origin.y) ||
        !isfinite(box.size.width) || !isfinite(box.size.height)) return NO;
    *out = box;
    return YES;
}

static BOOL CPMatches(CGRect a, CGRect b) {
    return fabs(a.origin.x - b.origin.x) <= 1 && fabs(a.origin.y - b.origin.y) <= 1 &&
           fabs(a.size.width - b.size.width) <= 1 && fabs(a.size.height - b.size.height) <= 1;
}

static BOOL CPSidebarRect(CGRect area, CGRect frame) {
    return fabs(area.origin.x - frame.origin.x) <= 1 && area.size.width >= 150 &&
           area.size.height > 80 && area.size.width < frame.size.width &&
           CGRectGetMaxX(area) <= CGRectGetMaxX(frame) && area.origin.y > frame.origin.y &&
           CGRectGetMaxY(area) <= CGRectGetMaxY(frame);
}

// Same clipped coverage and centering thresholds as Windows. A sheet or
// dialog role alone must never hide the panel for a small prompt or menu.
static BOOL CPCoversClient(CGRect area, CGRect frame) {
    CGFloat w = frame.size.width, h = frame.size.height;
    CGRect clipped = CGRectIntersection(area, frame);
    return !CGRectIsEmpty(clipped) &&
           CGRectGetMinX(clipped) <= frame.origin.x + 0.20 * w &&
           CGRectGetMaxX(clipped) >= frame.origin.x + 0.80 * w &&
           CGRectGetMinY(clipped) <= frame.origin.y + 0.24 * h &&
           CGRectGetMaxY(clipped) >= frame.origin.y + 0.76 * h &&
           clipped.size.width >= 0.66 * w && clipped.size.height >= 0.58 * h;
}

// A qualifying preview covers the center. Ask only the host application for
// the element there, then inspect its ancestors, independent of sidebar cache.
// 1 = covered, 0 = clear, -1 = AX unavailable or the bounded walk expired.
static int CPPreview(pid_t pid, CGRect frame) {
    NSTimeInterval deadline = CPNow() + 0.10;
    id app = CFBridgingRelease(AXUIElementCreateApplication(pid));
    if (!app) return -1;
    AXUIElementRef application = (__bridge AXUIElementRef)app;
    AXUIElementSetMessagingTimeout(application, 0.04f);
    AXUIElementRef hit = NULL;
    if (AXUIElementCopyElementAtPosition(application, (float)CGRectGetMidX(frame),
                                         (float)CGRectGetMidY(frame), &hit) != kAXErrorSuccess) return -1;
    id node = CFBridgingRelease(hit);
    NSArray *keys = @[@"AXRole", @"AXSubrole", @"AXModal", @"AXParent"];
    NSArray *dialogs = @[@"AXDialog", @"AXSheet", @"AXSystemDialog",
                         @"AXApplicationDialog", @"AXApplicationAlertDialog"];
    for (int depth = 0; depth < 24 && CPNow() < deadline && CPElement(node); ++depth) {
        AXUIElementRef element = (__bridge AXUIElementRef)node;
        AXUIElementSetMessagingTimeout(element, 0.04f);
        CFArrayRef raw = NULL;
        if (AXUIElementCopyMultipleAttributeValues(element, (__bridge CFArrayRef)keys, 0, &raw)
            != kAXErrorSuccess) return -1;
        NSArray *attrs = CFBridgingRelease(raw);
        if (attrs.count != keys.count) return -1;
        id role = attrs[0], subrole = attrs[1], modal = attrs[2];
        BOOL dialog = [dialogs containsObject:role] || [dialogs containsObject:subrole] ||
                      ([modal isKindOfClass:NSNumber.class] && [modal boolValue]);
        if (dialog) {
            CGRect area;
            if (!CPBounds(node, &area)) return -1;
            // A separate top-level dialog can itself be the Quartz candidate.
            // Comparing it with itself would make a tiny prompt look full-screen.
            if ([role isEqual:@"AXWindow"] && CPMatches(area, frame)) return 0;
            return CPCoversClient(area, frame) ? 1 : 0;
        }
        if ([role isEqual:@"AXWindow"] || [role isEqual:@"AXApplication"]) return 0;
        node = attrs[3];
    }
    return -1;
}

typedef struct {
    CGRect frame;
    unsigned remaining;
    NSTimeInterval deadline;
    BOOL mainAtLeft;
} CPSearch;

// Electron exposes the scrollable navigation viewport as a group on some
// releases. Never read control values, titles or chat text.
static id CPFindSidebar(id node, unsigned depth, BOOL navigation, CPSearch *search) {
    if (depth >= 28 || !search->remaining || CPNow() > search->deadline) return nil;
    search->remaining--;
    CGRect area;
    if (!CPBounds(node, &area) || area.size.height <= 80 || area.size.width < 150 ||
        fabs(area.origin.x - search->frame.origin.x) >= 12) return nil;
    id subrole = CPAttribute(node, kAXSubroleAttribute);
    if ([subrole isEqual:@"AXLandmarkMain"]) {
        search->mainAtLeft = YES;
        return nil;
    }
    if ([subrole isEqual:@"AXLandmarkBanner"] || [subrole isEqual:@"AXEmptyGroup"]) return nil;
    navigation = navigation || [subrole isEqual:@"AXLandmarkNavigation"];
    if (CPSidebarRect(area, search->frame)) {
        BOOL sidebar = navigation, scrollable = NO;
        id classes = CPAttribute(node, CFSTR("AXDOMClassList"));
        if ([classes isKindOfClass:NSArray.class]) {
            for (NSString *item in classes) {
                if (![item isKindOfClass:NSString.class]) continue;
                sidebar |= [item containsString:@"--sidebar-footer-height"];
                scrollable |= [item isEqual:@"overflow-y-auto"] || [item isEqual:@"overflow-y-scroll"];
            }
        }
        if (sidebar && (scrollable || [CPAttribute(node, kAXRoleAttribute) isEqual:@"AXScrollArea"])) {
            return node;
        }
    }
    id children = CPAttribute(node, kAXChildrenAttribute);
    if (![children isKindOfClass:NSArray.class]) return nil;
    unsigned count = 0;
    for (id child in children) {
        if (++count > 16 || !search->remaining || CPNow() > search->deadline) break;
        id found = CPFindSidebar(child, depth + 1, navigation, search);
        if (found) return found;
    }
    return nil;
}

// This cache is accessed only by the single in-flight worker.
@interface CPSidebarReader : NSObject
- (CPMeasurement)readPID:(pid_t)pid window:(CGWindowID)windowID frame:(CGRect)frame;
@end

@implementation CPSidebarReader {
    pid_t _pid;
    CGWindowID _windowID;
    id _window;
    id _scroll;
    NSTimeInterval _expiration;
    NSTimeInterval _coveredUntil;
    BOOL _missedOnce;
}

- (CPMeasurement)readPID:(pid_t)pid window:(CGWindowID)windowID frame:(CGRect)target {
    CPMeasurement unknown = {0};
    int preview = CPPreview(pid, target);
    NSTimeInterval now = CPNow();
    if (preview > 0) {
        _coveredUntil = now + 0.85;
        _missedOnce = NO;
    } else if (preview == 0) {
        if (_missedOnce) _coveredUntil = 0;
        _missedOnce = YES;
    }
    if (now < _coveredUntil) return (CPMeasurement){.kind = CPCovered};
    CGRect frame, area;
    BOOL cached = pid == _pid && windowID == _windowID && CPNow() < _expiration &&
                  CPBounds(_window, &frame) && CPMatches(frame, target) &&
                  CPBounds(_scroll, &area) && CPSidebarRect(area, frame);
    if (!cached) {
        _window = nil;
        _scroll = nil;
        id app = CFBridgingRelease(AXUIElementCreateApplication(pid));
        id windows = CPAttribute(app, kAXWindowsAttribute);
        if (![windows isKindOfClass:NSArray.class]) return unknown;
        for (id window in windows) {
            if (!CPBounds(window, &frame) || !CPMatches(frame, target)) continue;
            CPSearch search = {frame, 80, CPNow() + 0.45, NO};
            id scroll = CPFindSidebar(window, 0, NO, &search);
            if (!scroll || !CPBounds(scroll, &area) || !CPSidebarRect(area, frame)) {
                if (search.mainAtLeft) unknown.kind = CPHidden;
                return unknown;
            }
            _pid = pid;
            _windowID = windowID;
            _window = window;
            _scroll = scroll;
            _expiration = CPNow() + 4;
            break;
        }
        if (!_scroll) return unknown;
    }
    return (CPMeasurement){CPMeasured, area.size.width, area.origin.y - frame.origin.y,
                           CGRectGetMaxY(frame) - CGRectGetMaxY(area)};
}
@end

#pragma mark - Main-thread panel and menu

// Slint's software renderer writes premultiplied BGRA. Softbuffer 0.4 on
// macOS wraps that very buffer as BGRX. Restore the alpha metadata on our
// own layer without copying pixels or reading any other window.
static CGImageRef CPSoftwareImage(CALayer *layer) {
    CGImageRef image = (__bridge CGImageRef)layer.contents;
    if (!image || CFGetTypeID(image) != CGImageGetTypeID() ||
        CGImageGetBitsPerPixel(image) != 32 || CGImageGetBitsPerComponent(image) != 8 ||
        (CGImageGetBitmapInfo(image) & kCGBitmapByteOrderMask) != kCGBitmapByteOrder32Little ||
        CGImageGetAlphaInfo(image) != kCGImageAlphaNoneSkipFirst) return NULL;
    return image;
}

@interface CPBackdrop : NSVisualEffectView
- (BOOL)attach:(NSView *)view;
- (void)detach;
@end

@implementation CPBackdrop {
    CALayer *_surface;
}

- (BOOL)attach:(NSView *)view {
    if (_surface && _surface.superlayer == view.layer && self.superview == view.superview) return YES;
    [self detach];
    if (!view.superview) return NO;
    for (CALayer *candidate in view.layer.sublayers) {
        if (!CPSoftwareImage(candidate)) continue;
        _surface = candidate;
        [_surface addObserver:self forKeyPath:@"contents" options:0 context:&_surface];
        self.material = NSVisualEffectMaterialMenu;
        self.blendingMode = NSVisualEffectBlendingModeBehindWindow;
        self.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
        self.frame = view.frame;
        [view.superview addSubview:self positioned:NSWindowBelow relativeTo:view];
        return YES;
    }
    return NO;
}

- (void)detach {
    if (_surface) {
        [_surface removeObserver:self forKeyPath:@"contents" context:&_surface];
        _surface = nil;
    }
    [self removeFromSuperview];
}

- (void)observeValueForKeyPath:(NSString *)path ofObject:(id)object
                        change:(NSDictionary *)change context:(void *)context {
    if (context != &_surface) {
        [super observeValueForKeyPath:path ofObject:object change:change context:context];
        return;
    }
    CGImageRef source = CPSoftwareImage(_surface);
    if (!source || self.hidden) return; // Also skips our own premultiplied image.
    CGImageRef rgba = CGImageCreate(CGImageGetWidth(source), CGImageGetHeight(source), 8, 32,
        CGImageGetBytesPerRow(source), CGImageGetColorSpace(source),
        kCGBitmapByteOrder32Little | kCGImageAlphaPremultipliedFirst,
        CGImageGetDataProvider(source), NULL, false, CGImageGetRenderingIntent(source));
    if (rgba) {
        _surface.contents = (__bridge id)rgba;
        CGImageRelease(rgba);
    }
}
@end

@interface CPPaneBridge : NSObject
- (instancetype)initWithView:(NSView *)view;
- (BOOL)sample:(CPReading *)reading;
- (BOOL)material:(BOOL)enabled dark:(BOOL)dark;
- (void)place:(CPRect)rect;
- (void)hide;
- (BOOL)requestStandalone;
- (BOOL)open:(NSString *)link;
- (NSString *)archiveCLI;
- (uint8_t)takeAction;
- (void)invalidate;
@end

@implementation CPPaneBridge {
    __weak NSView *_view;
    __weak NSWindow *_configured;
    CPBackdrop *_backdrop;
    BOOL _hostActive;
    NSStatusItem *_status;
    NSMenuItem *_toggle;
    NSRunningApplication *_host;
    NSTimeInterval _nextLookup;
    CGWindowID _windowID;
    CGWindowID _standaloneWindow;
    NSTimeInterval _standaloneDeadline;
    CPSidebarReader *_reader;
    CPMeasurement _measurement;
    BOOL _pending, _trusted, _covered;
    NSTimeInterval _nextRead, _nextTrust;
    uint8_t _action;
}

- (instancetype)initWithView:(NSView *)view {
    if (!(self = [super init])) return nil;
    _view = view;
    [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
    _status = [NSStatusBar.systemStatusBar statusItemWithLength:NSSquareStatusItemLength];
    _status.button.image = [NSImage imageWithSystemSymbolName:@"sidebar.left"
                                      accessibilityDescription:@"Codex Panes"];
    _status.button.toolTip = @"Codex Panes · 等待 ChatGPT";
    NSMenu *menu = [[NSMenu alloc] initWithTitle:@"Codex Panes"];
    menu.autoenablesItems = NO;
    NSMenuItem *show = [menu addItemWithTitle:@"显示分栏" action:@selector(choose:) keyEquivalent:@""];
    show.target = self;
    show.tag = 1;
    _toggle = [menu addItemWithTitle:@"展开或收起分栏" action:@selector(choose:) keyEquivalent:@""];
    _toggle.target = self;
    _toggle.tag = 2;
    [menu addItem:NSMenuItem.separatorItem];
    NSMenuItem *quit = [menu addItemWithTitle:@"退出 Codex Panes" action:@selector(choose:) keyEquivalent:@""];
    quit.target = self;
    quit.tag = 3;
    _status.menu = menu;
    return self;
}

- (void)choose:(NSMenuItem *)item {
    if (_action != 3) _action = (uint8_t)item.tag;
    if (item.tag == 1 && NSApp.hidden) [NSApp unhideWithoutActivation];
    _nextLookup = 0;
    _nextRead = 0;
}

// The native "New standalone chat" command sets activeProject to null. A
// plain /new link can instead inherit the last project. Send only the native
// command to this client, never a global event or a new shortcut registration.
- (BOOL)postStandalone {
    NSRunningApplication *host = _host;
    pid_t pid = host.processIdentifier;
    CGRect frame;
    if (!_configured.visible || _covered || _measurement.kind == CPHidden ||
        pid <= 0 || _windowID == kCGNullWindowID || CPVisibleWindow(host, &frame) != _windowID ||
        !CGPreflightPostEventAccess() || host.terminated ||
        NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier != pid) return NO;
    CGEventRef down = CGEventCreateKeyboardEvent(NULL, kVK_ANSI_O, true);
    CGEventRef up = CGEventCreateKeyboardEvent(NULL, kVK_ANSI_O, false);
    BOOL ready = down && up;
    if (ready) {
        CGEventFlags flags = kCGEventFlagMaskCommand | kCGEventFlagMaskAlternate;
        CGEventSetFlags(down, flags);
        CGEventSetFlags(up, flags);
        CGEventPostToPid(pid, down);
        CGEventPostToPid(pid, up);
    }
    if (down) CFRelease(down);
    if (up) CFRelease(up);
    return ready;
}

- (BOOL)requestStandalone {
    _standaloneWindow = kCGNullWindowID;
    if (!NSThread.isMainThread || !_host || _host.terminated || !_configured.visible ||
        _windowID == kCGNullWindowID || _covered || _measurement.kind == CPHidden) return NO;
    pid_t front = NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier;
    if (front == _host.processIdentifier) return [self postStandalone];
    CGRect frame;
    if (front != getpid() || CPVisibleWindow(_host, &frame) != _windowID ||
        ![_host activateWithOptions:0] || !CGPreflightPostEventAccess()) return NO;
    // Activation can complete on a later turn of the AppKit event loop.
    // Reuse the panel's existing poll, without blocking or spinning the loop.
    _standaloneWindow = _windowID;
    _standaloneDeadline = CPNow() + 0.35;
    return YES;
}

- (uint8_t)takeAction {
    uint8_t result = _action;
    _action = 0;
    if (_standaloneWindow != kCGNullWindowID) {
        BOOL valid = _standaloneWindow == _windowID && CPNow() < _standaloneDeadline;
        if (!result && valid && NSWorkspace.sharedWorkspace.frontmostApplication.processIdentifier == getpid())
            return 0;
        _standaloneWindow = kCGNullWindowID;
        if (!result && (!valid || ![self postStandalone])) return 5;
    }
    return result;
}

- (void)invalidate {
    [_backdrop detach];
    if (_status) {
        _status.menu = nil;
        [NSStatusBar.systemStatusBar removeStatusItem:_status];
        _status = nil;
    }
    _view = nil;
}

- (void)readSidebar:(CGRect)target {
    NSTimeInterval now = CPNow();
    if (now >= _nextTrust) {
        // Use any existing grant silently. A missing grant uses the normal
        // window-based layout and never triggers an authorization request.
        _trusted = AXIsProcessTrusted();
        _nextTrust = now + (_trusted ? 1 : 2);
        if (!_trusted) {
            _measurement = (CPMeasurement){0};
            _covered = NO;
            _reader = nil;
        }
    }
    if (!_trusted || _pending || now < _nextRead) return;
    if (!_reader) _reader = [CPSidebarReader new];
    CPSidebarReader *reader = _reader;
    pid_t pid = _host.processIdentifier;
    CGWindowID windowID = _windowID;
    _pending = YES;
    __weak CPPaneBridge *weakSelf = self;
    dispatch_async(dispatch_get_global_queue(QOS_CLASS_USER_INITIATED, 0), ^{
        @autoreleasepool {
            CPMeasurement result = [reader readPID:pid window:windowID frame:target];
            dispatch_async(dispatch_get_main_queue(), ^{
                CPPaneBridge *owner = weakSelf;
                if (!owner) return;
                owner->_pending = NO;
                if (owner->_reader != reader || owner->_windowID != windowID ||
                    owner->_host.processIdentifier != pid) return;
                // Suspension is independent of the last good viewport and
                // never modifies the user's folded state in the Rust layer.
                owner->_covered = result.kind == CPCovered;
                if (!owner->_covered) owner->_measurement = result;
                owner->_nextRead = CPNow() + (owner->_covered || result.kind == CPMeasured ? 0.08 : 0.5);
            });
        }
    });
}

- (BOOL)sample:(CPReading *)reading {
    if (!_view || NSApp.hidden) return NO;
    if (NSApp.activationPolicy == NSApplicationActivationPolicyRegular) {
        // winit can finish configuring the application after creating the view.
        [NSApp setActivationPolicy:NSApplicationActivationPolicyAccessory];
    }
    NSRunningApplication *front = NSWorkspace.sharedWorkspace.frontmostApplication;
    pid_t ownPID = NSProcessInfo.processInfo.processIdentifier;
    if (_host.terminated) {
        _host = nil;
        _windowID = kCGNullWindowID;
        _reader = nil;
        _nextLookup = 0;
    }
    // At login the panel can spend hours waiting. Do not enumerate apps or
    // windows until the client (or this app's own controls) comes forward.
    if (front.processIdentifier != ownPID &&
        ![front.bundleIdentifier.lowercaseString hasPrefix:@"com.openai."]) return NO;
    BOOL otherClient = front.processIdentifier != ownPID &&
        front.processIdentifier != _host.processIdentifier &&
        [front.bundleIdentifier.lowercaseString hasPrefix:@"com.openai."];
    NSTimeInterval now = CPNow();
    if ((!_host || _host.terminated || otherClient) && now >= _nextLookup) {
        _host = CPFindClient();
        _nextLookup = now + 1;
        _windowID = kCGNullWindowID;
    }
    if (!_host || _host.terminated ||
        (front.processIdentifier != ownPID && front.processIdentifier != _host.processIdentifier)) return NO;

    CGRect frame;
    CGWindowID windowID = CPVisibleWindow(_host, &frame);
    if (windowID == kCGNullWindowID) return NO;
    if (windowID != _windowID) {
        _measurement = (CPMeasurement){0};
        _covered = NO;
        _reader = nil;
        _nextRead = 0;
        _windowID = windowID;
    }
    [self readSidebar:frame];
    if (_covered || _measurement.kind == CPHidden) return NO;

    *reading = (CPReading){0};
    _hostActive = front.processIdentifier == _host.processIdentifier;
    reading->frame = CPPoints(frame);
    reading->titlebar = [NSWindow frameRectForContentRect:NSZeroRect
                                               styleMask:NSWindowStyleMaskTitled].size.height;
    if (_measurement.kind == CPMeasured) {
        // Preserve the sampled margins when a window moves between AX reads.
        CGRect area = CGRectMake(frame.origin.x, frame.origin.y + _measurement.top,
                                 _measurement.width, frame.size.height - _measurement.top - _measurement.bottom);
        if (area.size.height > 0 && CPSidebarRect(area, frame)) {
            reading->sidebar = CPPoints(area);
            reading->measured = 1;
        }
    }
    return YES;
}

- (BOOL)material:(BOOL)enabled dark:(BOOL)dark {
    if (!enabled) {
        if (_backdrop && !_backdrop.hidden) _backdrop.hidden = YES;
        return NO;
    }
    if (!_backdrop) _backdrop = [[CPBackdrop alloc] initWithFrame:NSZeroRect];
    if (![_backdrop attach:_view]) return NO;
    if (_backdrop.hidden) _backdrop.hidden = NO;
    NSAppearanceName name = dark ? NSAppearanceNameDarkAqua : NSAppearanceNameAqua;
    if (![_backdrop.appearance.name isEqual:name]) _backdrop.appearance = [NSAppearance appearanceNamed:name];
    NSVisualEffectState state = _hostActive ? NSVisualEffectStateActive : NSVisualEffectStateInactive;
    if (_backdrop.state != state) _backdrop.state = state;
    return YES;
}

- (void)place:(CPRect)rect {
    NSWindow *window = _view.window;
    NSScreen *primary = NSScreen.screens.firstObject;
    if (!window || !primary || !rect.width || !rect.height) return;
    if (_configured != window) {
        window.styleMask = NSWindowStyleMaskBorderless;
        window.restorable = NO;
        window.movable = NO;
        window.opaque = NO;
        window.backgroundColor = NSColor.clearColor;
        window.hasShadow = NO;
        window.hidesOnDeactivate = NO;
        window.level = NSFloatingWindowLevel;
        window.collectionBehavior = NSWindowCollectionBehaviorCanJoinAllSpaces |
                                    NSWindowCollectionBehaviorFullScreenAuxiliary |
                                    NSWindowCollectionBehaviorIgnoresCycle;
        _configured = window;
    }
    // Only AppKit uses a bottom-left origin. All other bridge geometry is
    // top-left, relative to the primary display, with signed secondary offsets.
    NSRect target = NSMakeRect(rect.x, NSMaxY(primary.frame) - rect.y - rect.height,
                               rect.width, rect.height);
    if (!NSEqualRects(window.frame, target)) [window setFrame:target display:YES animate:NO];
    if (!window.visible) {
        _status.button.toolTip = @"Codex Panes";
        [window orderFront:nil];
    }
    NSString *label = rect.width < 100 ? @"展开分栏" : @"收起分栏";
    if (![_toggle.title isEqualToString:label]) _toggle.title = label;
}

- (void)hide {
    _standaloneWindow = kCGNullWindowID;
    NSWindow *window = _view.window;
    _status.button.toolTip = @"Codex Panes · 等待 ChatGPT";
    if (window.visible) [window orderOut:nil];
}

- (NSString *)archiveCLI {
    NSRunningApplication *host = _host;
    if (!host || host.terminated || host.processIdentifier <= 0 || _windowID == kCGNullWindowID ||
        ![host.bundleIdentifier.lowercaseString hasPrefix:@"com.openai."]) return nil;
    NSURL *root = host.bundleURL.URLByResolvingSymlinksInPath;
    if (!root.isFileURL || !root.path.isAbsolutePath || ![root.pathExtension.lowercaseString isEqual:@"app"])
        return nil;
    // Never resolve the shell launcher in codex-cli/bin. Older versions
    // shipped the signed binary directly in Resources. Only use that layout
    // if the nested bundle is absent, not when its verification fails.
    NSURL *inner = [root URLByAppendingPathComponent:@"Contents/Resources/codex-cli/CodexCLI.app"
                                          isDirectory:YES];
    struct stat bundleInfo;
    if (!inner.fileSystemRepresentation) return nil;
    if (lstat(inner.fileSystemRepresentation, &bundleInfo) != 0) {
        if (errno != ENOENT) return nil;
        inner = nil;
    } else if (!S_ISDIR(bundleInfo.st_mode)) {
        return nil;
    }
    NSURL *cli = inner ? [inner URLByAppendingPathComponent:@"Contents/MacOS/codex" isDirectory:NO]
                       : [root URLByAppendingPathComponent:@"Contents/Resources/codex" isDirectory:NO];
    const char *path = cli.fileSystemRepresentation;
    struct stat before, after;
    if (!path || ![cli.URLByResolvingSymlinksInPath.path isEqualToString:cli.path] ||
        lstat(path, &before) != 0 || !S_ISREG(before.st_mode) ||
        (before.st_mode & (S_IWOTH | S_ISUID | S_ISGID)) ||
        ![NSFileManager.defaultManager isExecutableFileAtPath:cli.path]) return nil;
    // Restrict the target to a native or universal Mach-O, never a script.
    int fd = open(path, O_RDONLY | O_CLOEXEC | O_NOFOLLOW | O_NONBLOCK);
    if (fd < 0) return nil;
    uint32_t magic = 0;
    ssize_t count = read(fd, &magic, sizeof(magic));
    close(fd);
    if (count != sizeof(magic) || (magic != MH_MAGIC_64 && magic != FAT_CIGAM &&
        magic != FAT_MAGIC && magic != FAT_CIGAM_64 && magic != FAT_MAGIC_64)) return nil;
    if (!CPTrustedCLI(host.processIdentifier, root, cli, inner) || host.terminated ||
        lstat(path, &after) != 0 || before.st_dev != after.st_dev || before.st_ino != after.st_ino ||
        before.st_size != after.st_size || before.st_ctimespec.tv_sec != after.st_ctimespec.tv_sec ||
        before.st_ctimespec.tv_nsec != after.st_ctimespec.tv_nsec ||
        ![cli.URLByResolvingSymlinksInPath.path isEqualToString:cli.path]) return nil;
    return cli.path;
}

- (BOOL)open:(NSString *)link {
    _standaloneWindow = kCGNullWindowID;
    if (!link) return NO;
    NSURLComponents *parts = [NSURLComponents componentsWithString:link];
    if (![parts.scheme isEqualToString:@"codex"] || ![parts.host isEqualToString:@"threads"] ||
        parts.port || parts.user || parts.password || parts.fragment) return NO;
    if ([parts.path isEqualToString:@"/new"]) {
        if (parts.query != nil) {
            NSURLQueryItem *item = parts.queryItems.firstObject;
            if (parts.queryItems.count != 1 || ![item.name isEqualToString:@"path"] ||
                ![item.value hasPrefix:@"/"]) return NO;
            BOOL directory = NO;
            if (![NSFileManager.defaultManager fileExistsAtPath:item.value isDirectory:&directory] ||
                !directory) return NO;
        }
    } else {
        if (parts.path.length != 37 || ![parts.path hasPrefix:@"/"] || parts.query) return NO;
        NSString *identifier = [parts.path substringFromIndex:1];
        if (![[NSUUID alloc] initWithUUIDString:identifier]) return NO;
    }
    NSURL *url = parts.URL;
    NSArray<NSURL *> *clients = CPClients();
    NSURL *running = _host.bundleURL.URLByResolvingSymlinksInPath;
    NSURL *application = running && [clients containsObject:running] ? running : clients.firstObject;
    if (!url || !application) return NO;
    [NSWorkspace.sharedWorkspace openURLs:@[url] withApplicationAtURL:application
                              configuration:[NSWorkspaceOpenConfiguration configuration]
                          completionHandler:nil];
    return YES;
}
@end

#pragma mark - Rust ABI

void *cp_macos_new(void *view) {
    @autoreleasepool {
        if (!view || !NSThread.isMainThread) return NULL;
        CPPaneBridge *owner = [[CPPaneBridge alloc] initWithView:(__bridge NSView *)view];
        return (__bridge_retained void *)owner;
    }
}

void cp_macos_drop(void *context) {
    @autoreleasepool {
        CPPaneBridge *owner = (__bridge_transfer CPPaneBridge *)context;
        [owner invalidate];
    }
}

uint8_t cp_macos_sample(void *context, CPReading *out) {
    @autoreleasepool { return [(__bridge CPPaneBridge *)context sample:out]; }
}

uint8_t cp_macos_material(void *context, uint8_t enabled, uint8_t dark) {
    @autoreleasepool { return [(__bridge CPPaneBridge *)context material:enabled dark:dark]; }
}

void cp_macos_place(void *context, CPRect rect) {
    @autoreleasepool { [(__bridge CPPaneBridge *)context place:rect]; }
}

void cp_macos_hide(void *context) {
    @autoreleasepool { [(__bridge CPPaneBridge *)context hide]; }
}

uint8_t cp_macos_new_standalone(void *context) {
    @autoreleasepool { return [(__bridge CPPaneBridge *)context requestStandalone]; }
}

uint8_t cp_macos_open(void *context, const char *url) {
    @autoreleasepool {
        return [(__bridge CPPaneBridge *)context open:[NSString stringWithUTF8String:url]];
    }
}

// Rust validates the exact release route before calling this browser-only bridge.
uint8_t cp_macos_open_update(const char *url) {
    @autoreleasepool {
        if (!url || !NSThread.isMainThread) return 0;
        NSString *link = [NSString stringWithUTF8String:url];
        if (![link hasPrefix:@"https://github.com/LokiForge/CodexPanes/releases/"]) return 0;
        NSURL *target = [NSURL URLWithString:link];
        return target && [NSWorkspace.sharedWorkspace openURL:target];
    }
}

// Read the new bundle from disk, not from the running process's NSBundle
// cache. The release digest authenticates the download against GitHub.
// An ad-hoc signature only checks the internal consistency of the bundle.
uint8_t cp_macos_check_update(const char *path, const char *expectedVersion) {
    @autoreleasepool {
        if (!path || !expectedVersion) return 0;
        NSString *name = [NSString stringWithUTF8String:path];
        NSString *version = [NSString stringWithUTF8String:expectedVersion];
        if (!name.isAbsolutePath || ![name.pathExtension isEqual:@"app"] || !version.length) return 0;
        NSURL *app = [NSURL fileURLWithPath:name isDirectory:YES];
        NSURL *plist = [app URLByAppendingPathComponent:@"Contents/Info.plist"];
        NSDictionary *info = [NSDictionary dictionaryWithContentsOfURL:plist error:NULL];
        if (![info[@"CFBundleIdentifier"] isEqual:@"io.github.lokiforge.codexpanes"] ||
            ![info[@"CFBundlePackageType"] isEqual:@"APPL"] ||
            ![info[@"CFBundleExecutable"] isEqual:@"CodexPanes"] ||
            ![info[@"CFBundleShortVersionString"] isEqual:version]) return 0;
        SecStaticCodeRef code = NULL;
        if (SecStaticCodeCreateWithPath((__bridge CFURLRef)app, kSecCSDefaultFlags, &code)
                != errSecSuccess) return 0;
        OSStatus result = SecStaticCodeCheckValidity(code,
            kSecCSStrictValidate | kSecCSCheckAllArchitectures, NULL);
        CFRelease(code);
        return result == errSecSuccess;
    }
}

// LaunchServices must open a fresh process, not reactivate the old menu
// bar application. Never block the AppKit thread waiting for its callback.
typedef void (*CPUpdateCompletion)(void *, uint8_t);
void cp_macos_launch_update(const char *path, void *context, CPUpdateCompletion finish) {
    @autoreleasepool {
        NSString *name = path ? [NSString stringWithUTF8String:path] : nil;
        if (!NSThread.isMainThread || !name.isAbsolutePath || ![name.pathExtension isEqual:@"app"]) {
            finish(context, 0);
            return;
        }
        NSURL *target = [NSURL fileURLWithPath:name isDirectory:YES];
        NSWorkspaceOpenConfiguration *options = [NSWorkspaceOpenConfiguration configuration];
        options.createsNewApplicationInstance = YES;
        options.activates = NO;
        [NSWorkspace.sharedWorkspace openApplicationAtURL:target configuration:options
            completionHandler:^(NSRunningApplication *app, NSError *error) {
                BOOL launched = !error && app && !app.terminated && app.processIdentifier > 0 &&
                    app.processIdentifier != getpid() &&
                    [app.bundleIdentifier isEqual:@"io.github.lokiforge.codexpanes"] &&
                    [app.bundleURL.URLByResolvingSymlinksInPath.path
                        isEqual:target.URLByResolvingSymlinksInPath.path];
                finish(context, launched ? 1 : 0);
            }];
    }
}

uint8_t cp_macos_archive_cli(void *context, char *buffer, size_t capacity) {
    @autoreleasepool {
        if (!context || !buffer || !capacity || !NSThread.isMainThread) return 0;
        NSString *path = [(__bridge CPPaneBridge *)context archiveCLI];
        return [path getFileSystemRepresentation:buffer maxLength:capacity];
    }
}

uint8_t cp_macos_system_dark(void) {
    @autoreleasepool {
        NSAppearanceName name = [NSApp.effectiveAppearance bestMatchFromAppearancesWithNames:
                                 @[NSAppearanceNameAqua, NSAppearanceNameDarkAqua]];
        return [name isEqualToString:NSAppearanceNameDarkAqua];
    }
}

uint8_t cp_macos_action(void *context) {
    @autoreleasepool { return [(__bridge CPPaneBridge *)context takeAction]; }
}

#pragma mark - User-controlled registration of this app at login

static BOOL CPIsApplicationBundle(void) {
    NSBundle *bundle = NSBundle.mainBundle;
    return bundle.bundleIdentifier.length > 0 && [bundle.bundleURL.pathExtension.lowercaseString isEqual:@"app"];
}

uint8_t cp_macos_autostart(void) {
    @autoreleasepool {
        return CPIsApplicationBundle() && SMAppService.mainAppService.status == SMAppServiceStatusEnabled;
    }
}

// Only called in response to the user's toggle. Never launch or register the host.
// 0 = applied, 1 = pending approval, 2 = missing app bundle, 3 = system error.
uint8_t cp_macos_set_autostart(uint8_t enable, int64_t *errorCode) {
    @autoreleasepool {
        if (!CPIsApplicationBundle()) return 2;
        SMAppService *service = SMAppService.mainAppService;
        SMAppServiceStatus before = service.status;
        if (enable && before == SMAppServiceStatusEnabled) return 0;
        if (enable && before == SMAppServiceStatusRequiresApproval) return 1;
        if (!enable && before == SMAppServiceStatusNotRegistered) return 0;

        NSError *error = nil;
        BOOL applied = enable ? [service registerAndReturnError:&error]
                              : [service unregisterAndReturnError:&error];
        SMAppServiceStatus after = service.status;
        if (enable && after == SMAppServiceStatusRequiresApproval) return 1;
        if (enable && after == SMAppServiceStatusEnabled) return 0;
        if (!enable && (applied || after == SMAppServiceStatusNotRegistered)) return 0;
        *errorCode = (int64_t)error.code;
        return 3;
    }
}

#pragma mark - Legacy preference import

static NSDictionary *CPSectionValues(id source, BOOL flags) {
    if (![source isKindOfClass:NSDictionary.class]) return @{};
    NSArray *palette = @[@"gray", @"blue", @"red", @"yellow", @"green", @"pink", @"purple",
                         @"cyan", @"orange"];
    NSMutableDictionary *values = [NSMutableDictionary dictionary];
    for (NSString *key in source) {
        if (![key isKindOfClass:NSString.class] || !key.length) continue;
        id value = [source objectForKey:key];
        if (flags && [value isKindOfClass:NSNumber.class]) {
            values[key] = [NSNumber numberWithBool:[value boolValue]];
        } else if (!flags && [value isKindOfClass:NSString.class] && [palette containsObject:value]) {
            values[key] = value;
        }
    }
    return values;
}

char *cp_macos_old_preferences(void) {
    @autoreleasepool {
        NSUserDefaults *defaults = NSUserDefaults.standardUserDefaults;
        id split = [defaults objectForKey:@"panes.splitRatio"];
        id folds = [defaults objectForKey:@"panes.folds"];
        id colors = [defaults objectForKey:@"panes.colors"];
        id automatic = [defaults objectForKey:@"panes.autoColors"];
        if (!split && !folds && !colors && !automatic) return NULL;

        double ratio = [split isKindOfClass:NSNumber.class] ? [split doubleValue] : 0;
        NSDictionary *settings = @{
            @"SplitRatio": @(isfinite(ratio) && ratio > 0 && ratio < 1 ? ratio : 0),
            @"SectionFolds": CPSectionValues(folds, YES),
            @"SectionColors": CPSectionValues(colors, NO),
            @"AutoColors": CPSectionValues(automatic, NO)
        };
        NSData *data = [NSJSONSerialization dataWithJSONObject:settings options:0 error:NULL];
        if (!data) return NULL;
        char *result = malloc(data.length + 1);
        if (!result) return NULL;
        memcpy(result, data.bytes, data.length);
        result[data.length] = 0;
        return result;
    }
}

void cp_macos_free_preferences(char *data) {
    free(data);
}
