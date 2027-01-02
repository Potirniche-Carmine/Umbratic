// A page an agent made, drawn by the system's own WebKit, on the Mac and the iPhone: `html` whole, as
// packages/app/src/DocumentViews.tsx has it. The page is somebody else's, so it gets no address, no files and nothing
// kept: it is loaded without a base, in a store of its own that is gone with it. A link opens in the person's browser
// and never here.
#import <React/RCTViewManager.h>
#import <TargetConditionals.h>
#import <WebKit/WebKit.h>

#if TARGET_OS_OSX
#import <AppKit/AppKit.h>
@compatibility_alias UMPlatformView NSView;
static const auto UMFills = NSViewWidthSizable | NSViewHeightSizable;
#else
#import <UIKit/UIKit.h>
@compatibility_alias UMPlatformView UIView;
static const auto UMFills = UIViewAutoresizingFlexibleWidth | UIViewAutoresizingFlexibleHeight;
#endif

@interface UMPageView : UMPlatformView <WKNavigationDelegate, WKUIDelegate>
@property (nonatomic, copy) NSString *html;
@end

static WKWebView *standbyWebView = nil;

static WKWebView *UMCreateWebView(CGRect frame)
{
  WKWebViewConfiguration *configuration = [WKWebViewConfiguration new];
  configuration.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
  configuration.preferences.javaScriptCanOpenWindowsAutomatically = NO;
#if !TARGET_OS_OSX
  // A video plays in its place on the page; an iPhone fills the screen with it otherwise.
  configuration.allowsInlineMediaPlayback = YES;
#endif
  WKWebView *view = [[WKWebView alloc] initWithFrame:frame configuration:configuration];
  view.autoresizingMask = UMFills;
  view.allowsLinkPreview = NO;
  return view;
}

static void UMWarmStandbyWebView(void)
{
  dispatch_async(dispatch_get_main_queue(), ^{
    if (standbyWebView) return;
    WKWebView *view = UMCreateWebView(CGRectMake(0, 0, 1, 1));
    [view loadHTMLString:@"" baseURL:nil];
    standbyWebView = view;
  });
}

@implementation UMPageView {
  WKWebView *_page;
}

- (instancetype)initWithFrame:(CGRect)frame
{
  if ((self = [super initWithFrame:frame])) {
    if (standbyWebView) {
      _page = standbyWebView;
      standbyWebView = nil;
      _page.frame = self.bounds;
      _page.autoresizingMask = UMFills;
      _page.allowsLinkPreview = NO;
    } else {
      _page = UMCreateWebView(self.bounds);
    }
    _page.navigationDelegate = self;
    _page.UIDelegate = self;
    [self addSubview:_page];
    UMWarmStandbyWebView();
  }
  return self;
}

#if TARGET_OS_OSX
- (BOOL)isFlipped
{
  return YES;
}
#endif

- (void)setHtml:(NSString *)html
{
  if (_html == html || [_html isEqualToString:html]) return;
  _html = [html copy];
  if (self.window) [_page loadHTMLString:_html ?: @"" baseURL:nil];
}

// Drawn while it is in a window: taken out of one, its scripts and sounds end at once and not when it is let go of.
#if TARGET_OS_OSX
- (void)viewDidMoveToWindow
{
  [super viewDidMoveToWindow];
  [self showPage];
}
#else
- (void)didMoveToWindow
{
  [super didMoveToWindow];
  [self showPage];
}
#endif

- (void)showPage
{
  [_page stopLoading];
  [_page loadHTMLString:self.window && _html ? _html : @"" baseURL:nil];
}

static void UMOpenOutside(NSURL *url)
{
  NSString *scheme = url.scheme.lowercaseString;
  if (![@[@"http", @"https", @"mailto"] containsObject:scheme ?: @""]) return;
#if TARGET_OS_OSX
  [NSWorkspace.sharedWorkspace openURL:url];
#else
  [UIApplication.sharedApplication openURL:url options:@{} completionHandler:nil];
#endif
}

- (void)webView:(WKWebView *)webView decidePolicyForNavigationAction:(WKNavigationAction *)action decisionHandler:(void (^)(WKNavigationActionPolicy))decide
{
  NSURL *url = action.request.URL;
  // The page itself, and a place within it.
  if ([url.scheme.lowercaseString isEqualToString:@"about"]) { decide(WKNavigationActionPolicyAllow); return; }
  if (action.navigationType == WKNavigationTypeLinkActivated) { UMOpenOutside(url); decide(WKNavigationActionPolicyCancel); return; }
  // What the page frames inside itself may load; the page never goes elsewhere by itself.
  BOOL framed = action.targetFrame && !action.targetFrame.isMainFrame && !url.isFileURL;
  decide(framed ? WKNavigationActionPolicyAllow : WKNavigationActionPolicyCancel);
}

- (WKWebView *)webView:(WKWebView *)webView createWebViewWithConfiguration:(WKWebViewConfiguration *)configuration forNavigationAction:(WKNavigationAction *)action windowFeatures:(WKWindowFeatures *)features
{
  if (action.navigationType == WKNavigationTypeLinkActivated) UMOpenOutside(action.request.URL);
  return nil;
}

@end

@interface UMPageViewManager : RCTViewManager
@end

@implementation UMPageViewManager

RCT_EXPORT_MODULE(UmbraticPage)
RCT_EXPORT_VIEW_PROPERTY(html, NSString)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (UMPlatformView *)view
{
  return [UMPageView new];
}

@end
