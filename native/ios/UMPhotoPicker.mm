// Photos for a message: the system's picker (which needs no access to the library), each photo made at most 2048
// points on its longer side and handed back as a JPEG `data:` URL, as `send` takes them from a phone.
#import <PhotosUI/PhotosUI.h>
#import <React/RCTBridgeModule.h>
#import <React/RCTUtils.h>
#import <UIKit/UIKit.h>

static const CGFloat UMPhotoLongest = 2048;

@interface UMPhotoPicker : NSObject <RCTBridgeModule, PHPickerViewControllerDelegate>
@end

@implementation UMPhotoPicker {
  RCTPromiseResolveBlock _resolve;
}

RCT_EXPORT_MODULE(UmbraticPhotos)

+ (BOOL)requiresMainQueueSetup
{
  return NO;
}

- (dispatch_queue_t)methodQueue
{
  return dispatch_get_main_queue();
}

RCT_EXPORT_METHOD(pick:(double)limit resolve:(RCTPromiseResolveBlock)resolve reject:(RCTPromiseRejectBlock)reject)
{
  if (_resolve) { reject(@"busy", @"Photos are already open.", nil); return; }
  PHPickerConfiguration *configuration = [PHPickerConfiguration new];
  configuration.filter = [PHPickerFilter imagesFilter];
  configuration.selectionLimit = MAX(1, (NSInteger)limit);
  configuration.preferredAssetRepresentationMode = PHPickerConfigurationAssetRepresentationModeCompatible;
  PHPickerViewController *picker = [[PHPickerViewController alloc] initWithConfiguration:configuration];
  picker.delegate = self;
  UIViewController *presenter = RCTPresentedViewController();
  if (!presenter) { reject(@"picker", @"Photos could not open.", nil); return; }
  _resolve = resolve;
  [presenter presentViewController:picker animated:YES completion:nil];
}

static NSDictionary *UMPhotoOf(UIImage *image)
{
  CGSize size = image.size;
  CGFloat scale = MIN(1, UMPhotoLongest / MAX(size.width, size.height));
  CGSize target = CGSizeMake(MAX(1, floor(size.width * scale)), MAX(1, floor(size.height * scale)));
  UIGraphicsImageRendererFormat *format = [UIGraphicsImageRendererFormat preferredFormat];
  format.scale = 1;
  format.opaque = YES;
  UIImage *drawn = [[[UIGraphicsImageRenderer alloc] initWithSize:target format:format] imageWithActions:^(UIGraphicsImageRendererContext *context) {
    [image drawInRect:CGRectMake(0, 0, target.width, target.height)];
  }];
  NSData *jpeg = UIImageJPEGRepresentation(drawn, 0.82);
  if (!jpeg) return nil;
  return @{
    @"uri": [@"data:image/jpeg;base64," stringByAppendingString:[jpeg base64EncodedStringWithOptions:0]],
    @"mediaType": @"image/jpeg",
    @"width": @(target.width),
    @"height": @(target.height),
  };
}

- (void)picker:(PHPickerViewController *)picker didFinishPicking:(NSArray<PHPickerResult *> *)results
{
  [picker dismissViewControllerAnimated:YES completion:nil];
  RCTPromiseResolveBlock resolve = _resolve;
  _resolve = nil;
  if (!resolve) return;
  NSMutableArray *photos = [NSMutableArray arrayWithCapacity:results.count];
  for (NSUInteger index = 0; index < results.count; index++) [photos addObject:[NSNull null]];
  dispatch_group_t group = dispatch_group_create();
  [results enumerateObjectsUsingBlock:^(PHPickerResult *result, NSUInteger index, BOOL *stop) {
    NSItemProvider *provider = result.itemProvider;
    if (![provider canLoadObjectOfClass:UIImage.class]) return;
    dispatch_group_enter(group);
    [provider loadObjectOfClass:UIImage.class completionHandler:^(id<NSItemProviderReading> object, NSError *error) {
      NSDictionary *photo = [object isKindOfClass:UIImage.class] ? UMPhotoOf((UIImage *)object) : nil;
      dispatch_async(dispatch_get_main_queue(), ^{
        if (photo) photos[index] = photo;
        dispatch_group_leave(group);
      });
    }];
  }];
  dispatch_group_notify(group, dispatch_get_main_queue(), ^{
    [photos removeObjectIdenticalTo:[NSNull null]];
    resolve(photos);
  });
}

@end
