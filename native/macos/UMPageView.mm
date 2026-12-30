// A page an agent made, drawn by the Mac's own WebKit: `html` whole, as packages/app/src/DocumentViews.tsx has it. The
// page is somebody else's, so it gets no address, no files and nothing kept: it is loaded without a base, in a store of
// its own that is gone with it. A link opens in the person's browser and never here.
#import <AppKit/AppKit.h>
#import <React/RCTViewManager.h>
#import <WebKit/WebKit.h>

@interface UMPageView : NSView <WKNavigationDelegate, WKUIDelegate>
@property (nonatomic, copy) NSString *html;
@end

@implementation UMPageView {
  WKWebView *_page;
}

- (instancetype)initWithFrame:(NSRect)frame
{
  if ((self = [super initWithFrame:frame])) {
    WKWebViewConfiguration *configuration = [WKWebViewConfiguration new];
    configuration.websiteDataStore = WKWebsiteDataStore.nonPersistentDataStore;
    configuration.preferences.javaScriptCanOpenWindowsAutomatically = NO;
    _page = [[WKWebView alloc] initWithFrame:self.bounds configuration:configuration];
    _page.autoresizingMask = NSViewWidthSizable | NSViewHeightSizable;
    _page.navigationDelegate = self;
    _page.UIDelegate = self;
    _page.allowsLinkPreview = NO;
    [self addSubview:_page];
  }
  return self;
}

- (BOOL)isFlipped
{
  return YES;
}

- (void)setHtml:(NSString *)html
{
  if (_html == html || [_html isEqualToString:html]) return;
  _html = [html copy];
  if (self.window) [_page loadHTMLString:_html ?: @"" baseURL:nil];
}

// Drawn while it is in a window: taken out of one, its scripts and sounds end at once and not when it is let go of.
- (void)viewDidMoveToWindow
{
  [super viewDidMoveToWindow];
  [_page stopLoading];
  [_page loadHTMLString:self.window && _html ? _html : @"" baseURL:nil];
}

static void UMOpenOutside(NSURL *url)
{
  NSString *scheme = url.scheme.lowercaseString;
  if ([@[@"http", @"https", @"mailto"] containsObject:scheme ?: @""]) [NSWorkspace.sharedWorkspace openURL:url];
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

- (NSView *)view
{
  return [UMPageView new];
}

@end
